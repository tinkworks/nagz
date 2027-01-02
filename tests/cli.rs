//! The built binary: `--base` in a git checkout, and its exit codes.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

/// These tests are about files, levels and exit codes, on whichever lints: each run checks those in preview too. `tests/preview.rs`
/// has the runs without.
const EVERY: [&str; 2] = ["--preview", "all"];

/// [`EVERY`], unless `args` ask for the doc links, which are no lints of these.
fn every(args: &[&str]) -> &'static [&'static str] {
    if args.contains(&"--doc-links") { &[] } else { &EVERY }
}

/// A directory under `CARGO_TARGET_TMPDIR`, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static N: AtomicU32 = AtomicU32::new(0);
        let name = format!("nagz-test-cli-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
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
        self.nagz_in("", None, args)
    }

    /// `nagz` on the directory `root` of this one, with `CLIPPY_CONF_DIR` when `conf_dir` is given.
    fn nagz_in(&self, root: &str, conf_dir: Option<&str>, args: &[&str]) -> Output {
        self.nagz_with(root, args, conf_dir.map(|dir| ("CLIPPY_CONF_DIR", dir)))
    }

    /// `nagz` on the directory `root` of this one, with `vars` in an environment that sets no flags, and with a `CARGO_HOME` that has
    /// nothing unless `vars` name one.
    fn nagz_with<'a>(&self, root: &str, args: &[&str], vars: impl IntoIterator<Item = (&'a str, &'a str)>) -> Output {
        let mut nagz = Command::new(env!("CARGO_BIN_EXE_nagz"));
        nagz.arg(self.0.join(root))
            .args(every(args))
            .args(args)
            .env_remove("CLIPPY_CONF_DIR")
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("CARGO_BUILD_RUSTFLAGS")
            .env_remove("RUSTC_WRAPPER")
            .env("CARGO_HOME", self.0.join("no-home"))
            .envs(vars);
        nagz.output().expect("nagz runs")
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

/// A tree at a base has `""` for its root, so a path that a manifest begins with `.` must name what one without it does.
#[test]
fn base_takes_a_leading_dot_in_a_manifests_paths_for_the_root() {
    let d = Dir::new();
    let manifest = |name: &str, rest: &str| format!("[package]\nname = \"{name}\"\nedition = \"2021\"\n{rest}");
    let workspace = "[lib]\npath = \"./src/lib.rs\"\n[dependencies]\nc = { path = \"./c\" }\n\
        [lints]\nworkspace = true\n[workspace]\nmembers = [\".\", \"./b\"]\n[workspace.lints.clippy]\ndbg_macro = \"deny\"\n";
    d.write("Cargo.toml", &manifest("a", workspace));
    for name in ["b", "c"] {
        d.write(&format!("{name}/Cargo.toml"), &manifest(name, "[lints]\nworkspace = true\n"));
    }
    for dir in ["", "b/", "c/"] {
        d.write(&format!("{dir}src/lib.rs"), "");
    }
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "base"]);
    // A manifest that the change touches is one that the run says it couldn't check.
    d.write("Cargo.toml", &manifest("a", &format!("{workspace}# changed\n")));
    for dir in ["", "b/", "c/"] {
        d.write(&format!("{dir}src/lib.rs"), "pub fn f(x: u8) -> u8 {\n    dbg!(x)\n}\n");
    }
    let out = d.nagz(&["--base", "main"]);
    let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(1), "{stdout}{stderr}");
    for at in ["--> src/lib.rs:2:5", "--> b/src/lib.rs:2:5", "--> c/src/lib.rs:2:5"] {
        assert!(stdout.contains(at), "{at}: {stdout}{stderr}");
    }
    assert!(!stderr.contains("wasn't checked: it"), "{stderr}");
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
fn a_workspace_pinned_to_an_older_clippy_is_warned() {
    let d = Dir::new();
    d.write("Cargo.toml", "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n");
    d.write("src/lib.rs", "pub fn f() {}\n");
    let said = |d: &Dir| String::from_utf8_lossy(&d.nagz(&[]).stderr).into_owned();
    assert!(!said(&d).contains("toolchain"));
    d.write("rust-toolchain", "stable\n");
    assert!(!said(&d).contains("toolchain"));
    d.write("rust-toolchain", "1.99.1\n");
    let err = said(&d);
    assert!(err.contains("is 1.99.1, and nagz matches clippy 1.100.1"), "{err}");
    assert_eq!(d.nagz(&[]).status.code(), Some(0));
}

#[test]
fn version_alone_prints_the_version() {
    for flag in ["--version", "-V"] {
        let out = Command::new(env!("CARGO_BIN_EXE_nagz")).arg(flag).output().expect("nagz runs");
        assert_eq!(out.status.code(), Some(0), "{flag}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            format!("nagz {} (matches clippy 1.100.1)\n", env!("CARGO_PKG_VERSION")),
            "{flag}"
        );
    }
    // With anything else it is still an unknown argument: nagz never checks something it wasn't asked to.
    let d = repo();
    assert_eq!(d.nagz(&["--version"]).status.code(), Some(2));
}

#[test]
fn an_unknown_revision_and_a_missing_one_are_errors_of_their_own() {
    let d = repo();
    assert_eq!(d.nagz(&["--base", "no-such-rev"]).status.code(), Some(3));
    assert_eq!(d.nagz(&["--base"]).status.code(), Some(2));
}

/// A symbolic link, of which git keeps only where it leads.
#[cfg(unix)]
fn link(d: &Dir, to: &str, at: &str) {
    let at = d.0.join(at);
    std::fs::create_dir_all(at.parent().expect("a parent")).expect("a directory");
    std::os::unix::fs::symlink(to, at).expect("a symlink");
}

#[cfg(unix)]
#[test]
fn a_symlinked_module_is_checked_on_both_sides() {
    let d = repo();
    d.write("shared/gen.rs", "pub fn g(o: Option<u8>) -> u8 { o.unwrap() }\n");
    link(&d, "../shared/gen.rs", "src/gen.rs");
    d.write("src/lib.rs", "mod old;\nmod new;\nmod gen;\n");
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "link"]);
    // What the base had is no news.
    d.write("src/lib.rs", "mod old;\nmod new;\nmod gen;\npub fn q() {}\n");
    let out = d.nagz(&["--base", "main"]);
    assert_eq!((out.status.code(), String::from_utf8_lossy(&out.stdout).as_ref()), (Some(0), ""));
    assert!(String::from_utf8_lossy(&d.nagz(&[]).stdout).contains("src/gen.rs:1:"));
    // A change to the file that the link leads to is one to the module.
    d.write("shared/gen.rs", "pub fn g(x: u8) -> u8 { dbg!(x) }\n");
    let out = d.nagz(&["--base", "main"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.code() == Some(1) && stdout.contains("--> src/gen.rs:1:"), "{stdout}");
    // So is one to where it leads.
    d.git(&["checkout", "-q", "shared/gen.rs"]);
    d.write("shared/other.rs", "pub fn g(x: u8) -> u8 { dbg!(x) }\n");
    std::fs::remove_file(d.0.join("src/gen.rs")).expect("a link of ours");
    link(&d, "../shared/other.rs", "src/gen.rs");
    let out = d.nagz(&["--base", "main"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.code() == Some(1) && stdout.contains("--> src/gen.rs:1:"), "{stdout}");
}

/// As clippy 1.100.1 has them with `--workspace --all-targets` (2026-12-20): each under the path of the link.
#[cfg(unix)]
#[test]
fn what_a_link_leads_to_is_checked() {
    let d = Dir::new();
    d.write("Cargo.toml", &format!("{DENY_UNWRAP}[workspace]\nmembers = [\"crates/*\"]\n"));
    d.write("src/lib.rs", "pub mod g;\npub mod plat;\n");
    d.write("shared/gen.rs", &format!("pub mod sub;\n{UNWRAP}"));
    d.write("src/g/sub.rs", UNWRAP);
    d.write("shared/plat/mod.rs", UNWRAP);
    d.write("shared/plat/unused.rs", UNWRAP);
    d.write("shared/t.rs", UNWRAP);
    d.write("shared/benches/b.rs", UNWRAP);
    d.write("elsewhere/c/Cargo.toml", &DENY_UNWRAP.replace("\"a\"", "\"c\""));
    d.write("elsewhere/c/src/lib.rs", UNWRAP);
    for (to, at) in [
        ("../shared/gen.rs", "src/g.rs"),
        ("../shared/plat", "src/plat"),
        ("../shared/t.rs", "tests/t.rs"),
        ("../shared/t.rs", "src/no_module.rs"),
        ("shared/benches", "benches"),
        ("../elsewhere/c", "crates/c"),
        // A cycle.
        ("..", "src/up"),
    ] {
        link(&d, to, at);
    }
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["commit", "-q", "--allow-empty", "-m", "empty"]);
    for args in [&[][..], &["--base", "main"]] {
        let out = d.nagz(args);
        let stdout = String::from_utf8_lossy(&out.stdout);
        for path in ["src/g.rs:2", "src/g/sub.rs:1", "src/plat/mod.rs:1", "tests/t.rs:1", "benches/b.rs:1", "crates/c/src/lib.rs:1"] {
            assert!(stdout.contains(&format!("--> {path}:")), "{args:?} {path} {stdout}{}", String::from_utf8_lossy(&out.stderr));
        }
        assert!(!stdout.contains("no_module") && !stdout.contains("src/up") && !stdout.contains("src/plat/unused"), "{args:?} {stdout}");
        assert_eq!(out.status.code(), Some(1));
    }
}

#[cfg(unix)]
#[test]
fn a_module_outside_of_the_tree_is_an_error() {
    let outer = Dir::new();
    outer.write("out/x.rs", "");
    outer.write("out/plat/mod.rs", "");
    for (lib, to, at, error) in [
        ("mod gen;\n", "../../out/x.rs", "src/gen.rs", "src/gen.rs"),
        ("mod gen;\n", "gone.rs", "src/gen.rs", "src/gen.rs"),
        ("mod plat;\n", "../../out/plat", "src/plat", "src/plat/mod.rs"),
        ("mod plat;\n", "../gone", "src/plat", "src/plat/mod.rs"),
        ("", "../../out/x.rs", "tests/t.rs", "tests/t.rs"),
        ("#[path = \"../../out/x.rs\"]\nmod x;\n", "x", "README", "out/x.rs"),
        ("", "../../out/x.rs", "src/not_used.rs", ""),
    ] {
        let _ = std::fs::remove_dir_all(outer.0.join("in"));
        let d = Dir(outer.0.join("in"));
        d.write("Cargo.toml", PACKAGE);
        d.write("src/lib.rs", lib);
        link(&d, to, at);
        let out = d.nagz(&[]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(if error.is_empty() { 0 } else { 4 }), "{lib} {at} -> {to}: {stderr}");
        assert!(error.is_empty() || stderr.contains(&format!("{error} wasn't checked")), "{lib} {at} -> {to}: {stderr}");
    }
}

/// Clippy 1.100.1 lints each, and nagz reads nothing out of the tree (2026-12-20): a directory that is a link out of it is
/// as a file that is.
#[cfg(unix)]
#[test]
fn a_member_or_a_target_directory_that_leads_out_of_the_tree_is_an_error() {
    let outer = Dir::new();
    outer.write("out/pkg/Cargo.toml", &DENY_UNWRAP.replace("\"a\"", "\"o\""));
    outer.write("out/pkg/src/lib.rs", "");
    outer.write("out/t/t.rs", "");
    for (members, to, at) in [
        ("crates/*", "../../out/pkg", "crates/o"),
        ("crates/o", "../../out/pkg", "crates/o"),
        ("", "../out/t", "tests"),
        ("", "../out/t", "examples"),
        ("", "../../out/t", "src/bin"),
    ] {
        let _ = std::fs::remove_dir_all(outer.0.join("in"));
        let d = Dir(outer.0.join("in"));
        let workspace = if members.is_empty() { String::new() } else { format!("[workspace]\nmembers = [\"{members}\"]\n") };
        d.write("Cargo.toml", &format!("{PACKAGE}{workspace}"));
        d.write("src/lib.rs", "");
        link(&d, to, at);
        d.git(&["init", "-q", "-b", "main"]);
        d.git(&["commit", "-q", "--allow-empty", "-m", "empty"]);
        for args in [&[][..], &["--base", "main"]] {
            let out = d.nagz(args);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(4), "{members} {at} -> {to} {args:?}: {stderr}");
            assert!(stderr.contains(&format!("{at} wasn't checked")), "{members} {at} -> {to} {args:?}: {stderr}");
        }
    }
}

/// Cargo 1.100.1 takes a link to nothing, or to a file, for no member and no directory of targets, and clippy gives 0
/// (2026-12-20): so does nagz, with and without `--base`.
#[cfg(unix)]
#[test]
fn a_link_to_nothing_or_to_a_file_is_no_directory_of_cargo_s() {
    let outer = Dir::new();
    outer.write("out/x.rs", "");
    for (members, to, at) in [
        ("crates/*", "../gone", "crates/o"),
        ("crates/*", "../../out/x.rs", "crates/o"),
        ("crates/o", "../gone", "crates/o"),
        ("", "../out/gone", "tests"),
        ("", "gone", "examples"),
    ] {
        let _ = std::fs::remove_dir_all(outer.0.join("in"));
        let d = Dir(outer.0.join("in"));
        let workspace = if members.is_empty() { String::new() } else { format!("[workspace]\nmembers = [\"{members}\"]\n") };
        d.write("Cargo.toml", &format!("{PACKAGE}{workspace}"));
        d.write("src/lib.rs", "");
        link(&d, to, at);
        d.git(&["init", "-q", "-b", "main"]);
        d.git(&["commit", "-q", "--allow-empty", "-m", "empty"]);
        for args in [&[][..], &["--base", "main"]] {
            let out = d.nagz(args);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(0), "{members} {at} -> {to} {args:?}: {stderr}");
            assert!(!stderr.contains("error"), "{members} {at} -> {to} {args:?}: {stderr}");
        }
    }
}

/// As rustc 1.100.1 finds them (2026-12-20): a `cfg_attr(.., path = ..)` on an inline module names the directory of its
/// modules in the builds where it holds, and the one of its name in the others.
#[test]
fn an_inline_module_s_cfg_attr_path_names_where_its_modules_are_too() {
    for (lib, want) in [
        (
            "#[cfg_attr(unix, path = \"vendor\")]\nmod m {\n    mod n;\n}\n",
            vec!["error unwrap_used src/m/n.rs:1", "error unwrap_used src/vendor/n.rs:1"],
        ),
        ("#[cfg_attr(all(), path = \"vendor\")]\nmod m {\n    mod n;\n}\n", vec!["error unwrap_used src/vendor/n.rs:1"]),
    ] {
        let files = [("Cargo.toml", DENY_UNWRAP), ("src/lib.rs", lib), ("src/vendor/n.rs", UNWRAP), ("src/m/n.rs", UNWRAP)];
        let files = if want.len() == 1 { &files[..3] } else { &files[..] };
        let want: Vec<String> = want.into_iter().map(String::from).collect();
        assert_eq!(run(files, &[]), (want, Some(1), vec![]), "{lib}");
    }
}

/// As rustc 1.100.1 finds them (2026-12-20): a `#[path]` on an inline module names the directory of its modules, a
/// directory that a listing leaves out included, and one through a link in the tree.
#[cfg(unix)]
#[test]
fn an_inline_module_s_path_names_where_its_modules_are() {
    for dir in [".g", "target", "vendor", "deep", "../up"] {
        let lib = format!("#[path = \"{dir}\"]\nmod m {{\n    mod n;\n}}\n");
        let at = format!("src/{dir}/n.rs").replace("src/../", "");
        let (found, code, errors) = run(&[("Cargo.toml", DENY_UNWRAP), ("src/lib.rs", &lib), (&at, UNWRAP)], &[]);
        assert_eq!((found, code, errors), (vec![format!("error unwrap_used {at}:1")], Some(1), vec![]), "{dir}");
    }
    // In a file that isn't a crate root or a `mod.rs`, a `#[path]` on an inline module starts from the file's directory, as
    // one at its top level does; a module in an inline one without starts from the directory of the file's name.
    for (a, at) in [("#[path = \"deep\"]\nmod m {\n    mod n;\n}\n", "src/deep/n.rs"), ("mod m {\n    mod n;\n}\n", "src/a/m/n.rs")] {
        let files = [("Cargo.toml", DENY_UNWRAP), ("src/lib.rs", "mod a;\n"), ("src/a.rs", a), (at, UNWRAP)];
        assert_eq!(run(&files, &[]), (vec![format!("error unwrap_used {at}:1")], Some(1), vec![]), "{a}");
    }
    let d = Dir::new();
    d.write("Cargo.toml", DENY_UNWRAP);
    d.write("src/lib.rs", "mod plat;\n");
    d.write("shared/plat/mod.rs", "#[path = \".g\"]\nmod m {\n    mod n;\n}\n");
    d.write("shared/plat/.g/n.rs", UNWRAP);
    link(&d, "../shared/plat", "src/plat");
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["commit", "-q", "--allow-empty", "-m", "empty"]);
    for args in [&[][..], &["--base", "main"]] {
        let out = d.nagz(args);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("--> src/plat/.g/n.rs:1:"), "{args:?} {stdout}{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(out.status.code(), Some(1), "{args:?}");
    }
}

/// Cargo 1.100.1 takes each directory that a pattern in `members` matches as a member, and fails on one with no
/// `Cargo.toml` (2026-12-20). A file it matches is none.
#[test]
fn a_pattern_in_members_that_matches_a_directory_with_no_manifest_is_an_error() {
    let member = PACKAGE.replace("\"a\"", "\"b\"");
    for (members, more, error) in [
        ("[\"crates/*\"]", "crates/docs/README.md", "`crates/docs`"),
        ("[\"crates/**\"]", "", "`crates`"),
        ("[\"crates/*/sub\"]", "crates/b/sub/README.md", "`crates/b/sub`"),
        ("[\"crates/*\"]\nexclude = [\"crates/docs\"]", "crates/docs/README.md", ""),
        ("[\"crates/*\"]", "crates/notes.txt", ""),
        ("[\"crates/*/sub\"]", "crates/b/README.md", ""),
    ] {
        let manifest = format!("{PACKAGE}[workspace]\nmembers = {members}\n");
        let files = [
            ("Cargo.toml", manifest.as_str()),
            ("src/lib.rs", ""),
            ("crates/b/Cargo.toml", &member),
            ("crates/b/src/lib.rs", ""),
            (more, ""),
        ];
        let (found, code, errors) = run(if more.is_empty() { &files[..4] } else { &files }, &[]);
        assert_eq!((found, code), (vec![], Some(if error.is_empty() { 0 } else { 4 })), "{members} {errors:?}");
        assert!(errors.iter().all(|e| e.starts_with("Cargo.toml wasn't checked")), "{members} {errors:?}");
        assert!(error.is_empty() || errors.iter().any(|e| e.contains(error)), "{members} {errors:?}");
        assert_eq!(errors.is_empty(), error.is_empty(), "{members} {errors:?}");
    }
}

/// Rustc 1.100.1 with `cargo clippy --all-targets` (`--all-features` for the feature) fails on each that is an error,
/// on macOS and Linux; on Windows on the `cfg(windows)` one, and on targets that are neither on those under `unix` and
/// `windows`; on no target on the others (2026-12-20). A `mod` that every target may have and that has no file leaves
/// nothing to check. One that only some targets lack is a warning: such a crate may refuse those with `compile_error!`.
#[test]
fn a_module_with_no_file_is_an_error_and_one_on_some_targets_a_warning() {
    const ERROR: u8 = 4;
    const WARNING: u8 = 1;
    let needs = ["bin", "example", "bench", "test"].map(|kind| {
        let name = &kind[..1];
        let dir = match kind {
            "bin" => "src/bin",
            "example" => "examples",
            "bench" => "benches",
            _ => "tests",
        };
        format!("[[{kind}]]\nname = \"{name}\"\npath = \"{dir}/{name}.rs\"\nrequired-features = [\"x\"]\nharness = false\n")
    });
    let feature = format!("{PACKAGE}[features]\nx = []\n{}", needs.concat());
    for (path, text, more, want) in [
        ("src/lib.rs", "mod m;\n", "", ERROR),
        ("src/lib.rs", "#[path = \"nope.rs\"]\nmod m;\n", "", ERROR),
        ("src/lib.rs", "#[cfg(test)]\nmod tests;\n", "", ERROR),
        ("src/lib.rs", "#[cfg(feature = \"x\")]\nmod m;\n", "", ERROR),
        ("src/lib.rs", "mod m {\n    mod n;\n}\n", "", ERROR),
        ("build.rs", "mod gen;\nfn main() {}\n", "", ERROR),
        ("src/lib.rs", "#[cfg_attr(feature = \"x\", path = \"u.rs\")]\nmod m;\n", "src/m.rs", ERROR),
        ("src/lib.rs", "#[cfg_attr(unix, path = \"u.rs\")]\nmod m;\n", "src/m.rs", WARNING),
        ("src/lib.rs", "#[cfg(windows)]\nmod w;\n", "", WARNING),
        ("src/lib.rs", "#[cfg_attr(unix, path = \"u.rs\")]\n#[cfg_attr(windows, path = \"w.rs\")]\nmod m;\n", "src/u.rs", WARNING),
        ("src/lib.rs", "#[cfg_attr(unix, path = \"u.rs\")]\n#[cfg_attr(windows, path = \"u.rs\")]\nmod m;\n", "src/u.rs", WARNING),
        ("src/lib.rs", "#[cfg(unix)]\n#[cfg_attr(unix, path = \"u.rs\")]\nmod m;\n", "src/u.rs", 0),
        ("src/lib.rs", "#[cfg_attr(all(), path = \"u.rs\")]\nmod m;\n", "src/u.rs", 0),
        ("src/lib.rs", "#[cfg_attr(not(unix), path = \"u.rs\")]\nmod m;\n", "src/m.rs", WARNING),
        ("src/lib.rs", "mod m;\n", "src/m.rs", 0),
        ("src/lib.rs", "#[cfg(any())]\nmod off;\n", "", 0),
        ("src/lib.rs", "#[cfg(all(test, not(test)))]\nmod off;\n", "", 0),
        ("src/lib.rs", "#[cfg_attr(any(), path = \"u.rs\")]\nmod m;\n", "src/m.rs", 0),
        ("src/lib.rs", "#[cfg(any())]\nmod m {\n    mod n;\n}\n", "", 0),
        // The profile that `cargo clippy` builds has these on every target, and every target has one of these values.
        ("src/lib.rs", "#[cfg(debug_assertions)]\nmod m;\n", "", ERROR),
        ("src/lib.rs", "#[cfg_attr(not(debug_assertions), path = \"r.rs\")]\nmod m;\n", "src/r.rs", ERROR),
        ("src/lib.rs", "#[cfg(debug_assertions)]\nmod m {\n    mod n;\n}\n", "", ERROR),
        ("src/lib.rs", "#[cfg(not(debug_assertions))]\nmod m;\n", "", 0),
        ("src/lib.rs", "#[cfg(any(target_endian = \"little\", target_endian = \"big\"))]\nmod m;\n", "", ERROR),
        (
            "src/lib.rs",
            "#[cfg(any(target_pointer_width = \"16\", target_pointer_width = \"32\", target_pointer_width = \"64\"))]\nmod m;\n",
            "",
            ERROR,
        ),
        // A name that no table knows may be on anywhere.
        ("src/lib.rs", "#[cfg(target_foo = \"x\")]\nmod m;\n", "", ERROR),
        // A value says what rustc reads in it, however it is written, and one that can't be read may be anything.
        (
            "src/lib.rs",
            "#[cfg(any(target_pointer_width = r\"16\", target_pointer_width = r#\"32\"#, target_pointer_width = \"\\x364\"))]\nmod m;\n",
            "",
            ERROR,
        ),
        ("src/lib.rs", "#[cfg(target_os = r\"macos\")]\nmod m;\n", "", WARNING),
        ("src/lib.rs", "#[cfg(target_os = \"mac\\u{6f}s\")]\nmod m;\n", "", WARNING),
        ("src/lib.rs", "#[cfg(target_os = b\"macos\")]\nmod m;\n", "", ERROR),
        // A target that needs a feature is built with it, as `--all-features` does.
        ("src/bin/b.rs", "mod m;\nfn main() {}\n", "", ERROR),
        ("examples/e.rs", "mod m;\nfn main() {}\n", "", ERROR),
        ("benches/b.rs", "mod m;\nfn main() {}\n", "", ERROR),
        ("tests/t.rs", "mod m;\n", "", ERROR),
    ] {
        let d = Dir::new();
        d.write("Cargo.toml", &feature);
        d.write("src/lib.rs", "");
        for target in ["src/bin/b.rs", "examples/e.rs", "benches/b.rs", "tests/t.rs"] {
            d.write(target, "fn main() {}\n");
        }
        d.write(path, text);
        if !more.is_empty() {
            d.write(more, "");
        }
        let out = d.nagz(&[]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let error = format!("error: {path} wasn't checked: rustc refuses its crate: there is no file for `mod");
        let warning = |l: &str| {
            l.starts_with(&format!("warning: {path}: on "))
                && l.contains(" of 332 targets, such as ")
                && l.contains("there is no file for `mod")
        };
        let said = [stderr.contains(&error), stderr.lines().any(warning)];
        let code = if want == ERROR { 4 } else { 0 };
        assert_eq!((out.status.code(), said), (Some(code), [want == ERROR, want == WARNING]), "{text} {stderr}");
    }
    // A change that adds one.
    let d = repo();
    d.write("src/lib.rs", "mod old;\nmod new;\nmod gone;\n");
    let out = d.nagz(&["--base", "main"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.code() == Some(4) && stderr.contains("there is no file for `mod gone`"), "{stderr}");
}

/// Rustc 1.100.1 with `cargo clippy --all-targets` fails on each (E0583), and reads `#[path]` as written (2026-12-20):
/// a value says what rustc reads in it wherever nagz compares one.
#[test]
fn a_value_says_what_rustc_reads_in_it_everywhere() {
    let manifest = format!("{DENY_UNWRAP}[features]\ndefault = [\"x\"]\nx = []\n");
    for value in ["\"x\"", "r\"x\"", "r#\"x\"#", "\"\\x78\""] {
        let lib = format!("#[cfg(test)]\nmod t {{\n    #[cfg(any(not(test), feature = {value}))]\n    mod m;\n}}\n");
        let (_, code, errors) = run(&[("Cargo.toml", &manifest), ("src/lib.rs", &lib)], &[]);
        assert_eq!(code, Some(4), "{value} {errors:?}");
    }
    for value in ["\"u.rs\"", "r\"u.rs\"", "\"\\u{75}.rs\""] {
        for lib in [format!("#[path = {value}]\nmod m;\n"), format!("#[cfg_attr(all(), path = {value})]\nmod n;\n")] {
            let found = run(&[("Cargo.toml", DENY_UNWRAP), ("src/lib.rs", &lib), ("src/u.rs", UNWRAP)], &[]);
            assert_eq!(found, (vec!["error unwrap_used src/u.rs:1".to_string()], Some(1), vec![]), "{lib}");
        }
    }
}

/// Rustc 1.100.1 fails on the first on every target, on the others on unix (2026-12-20): a `mod` in a file that a
/// `cfg_attr` path gives is looked for as in the file of the module's name.
#[test]
fn a_module_with_no_file_in_a_file_that_a_cfg_attr_path_gives_is_one_too() {
    for (attr, more, want) in [("all()", "", 4), ("unix", "src/m.rs", 0), ("unix", "", 0)] {
        let lib = format!("#[cfg_attr({attr}, path = \"u.rs\")]\nmod m;\n");
        let mut files = vec![("Cargo.toml", PACKAGE), ("src/lib.rs", lib.as_str()), ("src/u.rs", "mod k;\n")];
        if !more.is_empty() {
            files.push((more, ""));
        }
        let d = Dir::new();
        for (path, text) in &files {
            d.write(path, text);
        }
        let out = d.nagz(&[]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(want), "{attr} {more}: {stderr}");
        assert!(stderr.contains("src/u.rs") && stderr.contains("there is no file for `mod k`"), "{attr} {more}: {stderr}");
    }
}

/// Cargo 1.100.1 fails for each that isn't there, and clippy lints each that is outside (2026-12-20).
#[test]
fn a_target_that_is_not_in_the_tree_is_an_error() {
    let outer = Dir::new();
    outer.write("out/x.rs", "");
    for (about, table, error) in [
        ("", "[lib]\npath = \"../out/x.rs\"\n", "out/x.rs wasn't checked"),
        ("", "[[bin]]\nname = \"b\"\npath = \"../out/x.rs\"\n", "out/x.rs wasn't checked"),
        ("build = \"../out/x.rs\"\n", "", "out/x.rs wasn't checked"),
        ("", "[lib]\npath = \"gone.rs\"\n", "`gone.rs`"),
        ("", "[[bin]]\nname = \"b\"\n", "`[[bin]] b` has no `path`"),
        ("", "[[test]]\nname = \"t\"\n", "`[[test]] t` has no `path`"),
        ("", "[[bench]]\nname = \"b\"\npath = \"gone.rs\"\n", "`gone.rs`"),
        ("build = \"gone.rs\"\n", "", "`gone.rs`"),
        ("build = false\n", "[[example]]\nname = \"e\"\n", ""),
    ] {
        let d = Dir(outer.0.join("in"));
        d.write("Cargo.toml", &format!("{PACKAGE}{about}{table}"));
        d.write("src/lib.rs", "");
        d.write("examples/e.rs", "");
        let out = d.nagz(&[]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(if error.is_empty() { 0 } else { 4 }), "{about}{table}{stderr}");
        assert!(stderr.contains(error), "{about}{table}{stderr}");
    }
    let (_, code, errors) = run(&[("Cargo.toml", PACKAGE), ("src/other.rs", "")], &[]);
    assert_eq!((code, errors.len()), (Some(4), 1), "{errors:?}");
    assert!(errors[0].contains("the package has no target"), "{errors:?}");
}

/// Paths were compared as text: from `a/../one`, the crate-wide lints found nothing.
#[cfg(unix)]
#[test]
fn a_root_gives_the_same_answer_however_it_is_written() {
    let d = Dir::new();
    d.write("one/Cargo.toml", PACKAGE);
    d.write("one/src/lib.rs", "pub mod m;\n#[path = \"m.rs\"]\npub mod again;\n");
    d.write("one/src/m.rs", &format!("pub unsafe fn f() {{}}\n{BOOL}"));
    d.write("a/b/x", "");
    link(&d, "one", "linked");
    link(&d, "a/b", "deep");
    let absolute = d.0.join("one").display().to_string();
    let run = |root: &str, dir: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_nagz")).args(EVERY).arg(root).current_dir(d.0.join(dir)).output().expect("nagz runs");
        (String::from_utf8_lossy(&out.stdout).into_owned(), out.status.code())
    };
    let want = run("one", "");
    for lint in ["missing_safety_doc", "duplicate_mod", "needless_bool"] {
        assert!(want.0.contains(lint), "{want:?}");
    }
    let roots = ["a/../one", "./one", "one/", "one/.", "./a/./../one/", "linked", "linked/", "deep/../../one", "one/src/..", &absolute];
    for (root, dir) in
        roots.map(|root| (root, "")).into_iter().chain([(".", "one"), ("..", "one/src"), ("../one", "one"), ("../../one", "deep")])
    {
        assert_eq!(run(root, dir), want, "{root} from {dir:?}");
    }
}

/// Clippy 1.100.1 checks each (2026-12-20).
#[test]
fn a_module_or_a_member_in_a_directory_that_is_left_out_is_checked() {
    let d = Dir::new();
    let member = DENY_UNWRAP.replace("\"a\"", "\"v\"");
    let root = "[workspace]\nmembers = [\"vendor/v\"]\n[dependencies]\nw = { path = \"vendor/w\" }\n";
    d.write("Cargo.toml", &format!("{DENY_UNWRAP}{root}"));
    d.write("src/lib.rs", "pub mod target;\n#[path = \".hid/y.rs\"]\npub mod y;\n#[path = \"x.inc\"]\npub mod x;\n");
    d.write("src/target/mod.rs", &format!("pub mod vendor;\n{UNWRAP}"));
    d.write("src/target/vendor.rs", UNWRAP);
    d.write("src/target/debug.rs", UNWRAP);
    d.write("src/.hid/y.rs", UNWRAP);
    d.write("src/x.inc", UNWRAP);
    d.write("tests/vendor/main.rs", UNWRAP);
    for name in ["v", "w", "other"] {
        d.write(&format!("vendor/{name}/Cargo.toml"), &member.replace("\"v\"", &format!("\"{name}\"")));
        d.write(&format!("vendor/{name}/src/lib.rs"), UNWRAP);
    }
    d.write("target/debug/build/x.rs", UNWRAP);
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["commit", "-q", "--allow-empty", "-m", "empty"]);
    for args in [&[][..], &["--base", "main"]] {
        let out = d.nagz(args);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut found: Vec<&str> = stdout.lines().filter_map(|l| l.trim().strip_prefix("--> ")?.split(':').next()).collect();
        found.sort_unstable();
        let mut want = vec!["src/.hid/y.rs", "src/target/mod.rs", "src/target/vendor.rs", "src/x.inc"];
        want.extend(["tests/vendor/main.rs", "vendor/v/src/lib.rs", "vendor/w/src/lib.rs"]);
        assert_eq!((found, out.status.code()), (want, Some(1)), "{args:?} {}", String::from_utf8_lossy(&out.stderr));
    }
}

/// The files with a finding, each once, and the exit code.
fn files_found(d: &Dir, args: &[&str]) -> (Vec<String>, Option<i32>) {
    let out = d.nagz(args);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut found: Vec<String> =
        stdout.lines().filter_map(|l| Some(l.trim().strip_prefix("--> ")?.split(':').next()?.to_string())).collect();
    found.sort_unstable();
    found.dedup();
    (found, out.status.code())
}

/// #50. Clippy 1.100.1 checks each (2026-12-22), and not the two in `src/target` that nothing names.
#[test]
fn a_module_that_a_macro_s_tokens_name_is_checked_in_a_directory_that_is_left_out() {
    let d = Dir::new();
    d.write("Cargo.toml", DENY_UNWRAP);
    let lib = "macro_rules! pass { ($($i:item)*) => { $($i)* } }\nmod by_name;\n\
               pass! { pub mod vendor; pub mod plain; #[path = \".hid/h.rs\"] pub mod h; pub mod deep { pub mod node_modules; } }\n";
    d.write("src/lib.rs", lib);
    // As r-efi has its `vendor`, and in a macro's file one more macro.
    d.write("src/vendor.rs", "pub mod intel { pub mod console; }\npass! { pub mod more; }\n");
    d.write("src/by_name.rs", "pass! { mod target; }\n");
    let checked = [
        "src/.hid/h.rs",
        "src/by_name/target.rs",
        "src/deep/node_modules/mod.rs",
        "src/plain.rs",
        "src/vendor/intel/console.rs",
        "src/vendor/more.rs",
    ];
    for path in checked.iter().chain(&["src/target/debug.rs", "src/target/mod.rs"]) {
        d.write(path, UNWRAP);
    }
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["commit", "-q", "--allow-empty", "-m", "empty"]);
    let want = (checked.map(String::from).to_vec(), Some(1));
    assert_eq!(files_found(&d, &[]), want);
    assert_eq!(files_found(&d, &["--base", "main"]), want);
    // From a cache too, which has what a file's macros name.
    let cache = d.0.join("target/nagz-cache").display().to_string();
    d.write("target/keep", "");
    for _ in 0..2 {
        assert_eq!(files_found(&d, &["--cache", &cache]), want);
    }
    d.git(&["add", "-A", "-f"]);
    d.git(&["commit", "-q", "-m", "all"]);
    d.write("Cargo.toml", &DENY_UNWRAP.replace("deny", "warn"));
    d.write("src/vendor/more.rs", &UNWRAP.replace("fn f", "fn g"));
    assert_eq!(files_found(&d, &["--base", "HEAD"]).0, ["src/vendor/more.rs"]);
}

/// One that can't be read may hold anything, and a crate may have it: no clean answer.
#[test]
fn an_unreadable_file_that_a_macro_s_tokens_name_is_an_error() {
    let d = Dir::new();
    d.write("Cargo.toml", DENY_UNWRAP);
    d.write("src/lib.rs", "cfg_if! { if #[cfg(unix)] { mod vendor; } }\n");
    d.write("src/vendor/mod.rs", "");
    std::fs::write(d.0.join("src/vendor/mod.rs"), b"\xff\xfe").expect("a file");
    assert_eq!(files_found(&d, &[]), (vec![], Some(4)));
}

/// #50: with the levels of the root's own package, of the workspace or of a `clippy.toml` in the root, every file is
/// reached, also one that no listing has.
#[test]
fn a_file_that_is_no_target_is_not_named_by_where_the_checkout_is() {
    let d = Dir::new();
    d.write("Cargo.toml", "[package]\nname = \"a\"\nedition = \"2024\"\nautobins = false\n[lints.clippy]\nunwrap_used = \"warn\"\n");
    d.write("src/bin/x.rs", "pub fn f(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n");
    let name = |path: &Path| path.file_name().expect("a name").to_string_lossy().into_owned();
    // As `cargo_bin!("nagz")` does in a checkout called `nagz`: the directory's own name, and that of the one above it.
    for (named, is_read) in [(name(&d.0), false), (name(d.0.parent().expect("a parent")), false), ("bin".to_string(), true)] {
        d.write(
            "src/lib.rs",
            &format!("macro_rules! m {{ ($s:literal) => {{ pub fn s() -> &'static str {{ $s }} }} }}\nm!(\"{named}\");\n"),
        );
        let out = d.nagz(&[]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(out.status.code(), Some(0), "{named}: {stdout}{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(stdout.contains("--> src/bin/x.rs:2"), is_read, "{named}: {stdout}");
    }
}

#[test]
fn a_changed_manifest_in_the_root_reaches_a_module_in_vendor() {
    let shared = "[workspace]\nmembers = [\"m\"]\n[workspace.lints.clippy]\nunwrap_used = \"deny\"\n";
    let member = "[package]\nname = \"m\"\n[lints]\nworkspace = true\n";
    let lib = "mod vendor;\n#[cfg_attr(unix, path = \"target/x.rs\")]\nmod x;\nm! { mod node_modules; }\n";
    // A file that a macro loads has no `cfg(test)` handed down.
    let in_tests = lib.replace("m! { mod node_modules; }\n", "").replace("mod ", "#[cfg(test)]\nmod ");
    let no = |text: &str| text.replace("deny", "allow");
    let toml = |on: bool| format!("allow-unwrap-in-tests = {on}\n");
    for (dir, lib, before, after, rest) in [
        ("", lib, ("Cargo.toml", no(DENY_UNWRAP)), DENY_UNWRAP.to_string(), None),
        ("m/", lib, ("Cargo.toml", no(shared)), shared.to_string(), Some(("m/Cargo.toml", member))),
        ("m/", lib, ("m/Cargo.toml", no(DENY_UNWRAP)), DENY_UNWRAP.to_string(), Some(("Cargo.toml", "[workspace]\nmembers = [\"m\"]\n"))),
        ("", &in_tests, ("clippy.toml", toml(true)), toml(false), Some(("Cargo.toml", DENY_UNWRAP))),
    ] {
        let d = Dir::new();
        d.write(before.0, &before.1);
        if let Some((path, text)) = rest {
            d.write(path, text);
        }
        d.write(&format!("{dir}src/lib.rs"), lib);
        d.write(&format!("{dir}src/x.rs"), "");
        for path in ["src/node_modules/mod.rs", "src/target/x.rs", "src/vendor/mod.rs"] {
            d.write(&format!("{dir}{path}"), UNWRAP);
        }
        d.git(&["init", "-q", "-b", "main"]);
        d.git(&["add", "-A", "-f"]);
        d.git(&["commit", "-q", "-m", "all"]);
        assert_eq!(files_found(&d, &["--base", "HEAD"]), (vec![], Some(0)), "{before:?}");
        d.write(before.0, &after);
        let mut want = ["src/node_modules/mod.rs", "src/target/x.rs", "src/vendor/mod.rs"].map(|p| format!("{dir}{p}")).to_vec();
        if !lib.contains("node_modules") {
            want.remove(0);
        }
        assert_eq!(files_found(&d, &["--base", "HEAD"]), (want, Some(1)), "{before:?}");
    }
}

/// #50. `cargo clippy --workspace` 1.100.1 checks the library of `used`, a path dependency, and `one.rs` of `other` (2026-12-22).
#[test]
fn what_cargo_vendor_wrote_is_left_out_whatever_its_directory_is_called() {
    let d = Dir::new();
    let package = |name: &str| DENY_UNWRAP.replace("\"a\"", &format!("\"{name}\""));
    d.write("Cargo.toml", &format!("{DENY_UNWRAP}[workspace]\n[dependencies]\nused = {{ path = \"third_party/used\" }}\n"));
    d.write("src/lib.rs", "#[path = \"../third_party/other/src/one.rs\"]\nmod one;\n");
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["commit", "-q", "--allow-empty", "-m", "empty"]);
    for name in ["used", "other"] {
        let at = |path: &str| format!("third_party/{name}/{path}");
        d.write(&at("Cargo.toml"), &package(name));
        d.write(&at(".cargo-checksum.json"), "{\"files\":{},\"package\":null}");
        for path in ["src/lib.rs", "src/one.rs", "tests/inner/Cargo.toml", "tests/inner/src/lib.rs"] {
            d.write(&at(path), if path.ends_with("Cargo.toml") { DENY_UNWRAP } else { UNWRAP });
        }
    }
    let (found, _) = files_found(&d, &[]);
    // A `mod` of the workspace's reaches one file of `other`.
    let others: Vec<&String> = found.iter().filter(|p| !p.starts_with("third_party/used/")).collect();
    assert_eq!(others, ["third_party/other/src/one.rs"]);
    assert!(found.iter().any(|p| p == "third_party/used/src/lib.rs"), "{found:?}");
    assert_eq!(files_found(&d, &["--base", "main"]).0, found);
    // What is asked for is checked, the directory or one package.
    for (root, file) in [("third_party", "other/src/lib.rs"), ("third_party/other", "src/lib.rs")] {
        let out = Command::new(env!("CARGO_BIN_EXE_nagz")).args(EVERY).arg(d.0.join(root)).output().expect("nagz runs");
        assert!(String::from_utf8_lossy(&out.stdout).contains(&format!("--> {file}:")), "{root}");
    }
}

/// Cargo and clippy 1.100.1 fail on each of the first, and warn about each of the others (2026-12-20).
#[test]
fn a_manifest_that_cargo_refuses_is_an_error_and_one_it_warns_about_a_warning() {
    let shared = "[package]\nname = \"a\"\n[lints]\nworkspace = true\n[workspace]\n";
    for (manifest, clippy, names) in [
        ("[package]\nname = \"a\"\n[lints.clippy\n", "", "Cargo.toml wasn't checked: line 3: "),
        ("[package]\nname = \"a\"\n[lints.clippy]\ntodo = \"denied\"\n", "", "`lints.clippy.todo` is `denied`"),
        (shared, "", "no `[workspace.lints]`"),
        (PACKAGE, "too-many-arguments-treshold = 3\n", "clippy.toml wasn't checked: clippy 1.100.1 has no key"),
        (PACKAGE, "allow-unwrap-in-tests = \"yes\"\n", "`allow-unwrap-in-tests` is not"),
    ] {
        let files = [("Cargo.toml", manifest), ("clippy.toml", clippy), ("src/lib.rs", "")];
        let (_, code, errors) = run(&files, &[]);
        assert_eq!((code, errors.len()), (Some(4), 1), "{manifest}{clippy} {errors:?}");
        assert!(errors[0].contains(names), "{errors:?}");
    }
    let d = repo();
    d.write("Cargo.toml", &MANIFEST.replace("unwrap_used = \"warn\"", "unwrap-used = \"warn\""));
    for (args, unwraps) in [(&[][..], true), (&["--base", "main"], false)] {
        let out = d.nagz(args);
        let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert_eq!((out.status.code(), stdout.contains("unwrap_used")), (Some(0), unwraps), "{stdout}{stderr}");
        assert!(stderr.contains("warning: Cargo.toml: `workspace.lints.clippy.unwrap-used`"), "{stderr}");
    }
    d.write("Cargo.toml", &MANIFEST.replace("\"warn\"", "\"warning\""));
    assert_eq!(d.nagz(&["--base", "main"]).status.code(), Some(4));
}

/// As clippy 1.100.1 answers them (2026-12-31): a value of the wrong kind is refused in any case, a group that there isn't only where the
/// lint is on.
#[test]
fn an_order_of_items_that_clippy_refuses_is_an_error() {
    let lint = "clippy::arbitrary_source_item_ordering";
    let (warn, allow) = (format!("#![warn({lint})]\n"), format!("#![allow({lint})]\n"));
    let (expect, on) = (format!("#![expect({lint})]\n"), ["-W", lint]);
    let (letter, group) = ("source-item-ordering = [\"enums\"]\n", "module-items-ordered-within-groupings = [\"nope\"]\n");
    for (toml, lib, args, why) in [
        (letter, "", &[][..], Some("`enums` in `source-item-ordering` is none of")),
        (group, "", &[], None),
        (group, "", &on, Some("`nope` in `module-items-ordered-within-groupings` is none of")),
        (group, &warn, &[], Some("`nope`")),
        (group, &expect, &[], Some("`nope`")),
        (group, &allow, &on, None),
    ] {
        let (_, code, errors) = run(&[("Cargo.toml", PACKAGE), ("clippy.toml", toml), ("src/lib.rs", lib)], args);
        assert_eq!(
            (code, errors.len()),
            (Some(if why.is_some() { 4 } else { 0 }), usize::from(why.is_some())),
            "{toml}{lib}{args:?} {errors:?}"
        );
        assert!(why.is_none_or(|why| errors[0].contains("clippy.toml wasn't checked: ") && errors[0].contains(why)), "{errors:?}");
    }
}

/// As `cargo clippy --all-targets` 1.100.1 answers them (2027-01-02): a group that there isn't is refused where anything in a build has an attribute
/// that leaves the lint on.
#[test]
fn an_attribute_on_an_item_has_an_unknown_group_refused() {
    let lint = "clippy::arbitrary_source_item_ordering";
    let manifest = format!("{PACKAGE}[features]\nx = []\n");
    let case = |lib: &str, more: &[(&str, &str)], args: &[&str]| {
        let lib = lib.replace("LINT", lint);
        let more: Vec<(&str, String)> = more.iter().map(|(path, text)| (*path, text.replace("LINT", lint))).collect();
        let mut files = vec![
            ("Cargo.toml", manifest.as_str()),
            ("clippy.toml", "module-items-ordered-within-groupings = [\"nope\"]\n"),
            ("src/lib.rs", &lib),
        ];
        files.extend(more.iter().map(|(path, text)| (*path, text.as_str())));
        let (_, code, errors) = run(&files, args);
        let refused = errors.iter().filter(|e| e.starts_with("clippy.toml wasn't checked: `nope` in ")).count();
        assert_eq!((refused, errors.len()), (usize::from(code == Some(4)), refused), "{lib}{more:?} {code:?} {errors:?}");
        refused == 1
    };
    let on = ["-W", lint];
    for lib in [
        "pub mod a {\n    #[warn(LINT)]\n    pub fn b() {}\n}\n",
        "#[deny(LINT)]\npub mod a {}\n",
        "pub mod a {\n    #![warn(LINT)]\n}\n",
        "#[expect(LINT)]\npub fn b() {}\n",
        "#[warn(clippy::restriction)]\npub fn b() {}\n",
        "pub fn b() {\n    #[warn(LINT)]\n    let _x = 1;\n}\n",
        "pub struct S {\n    #[warn(LINT)]\n    pub a: u8,\n}\n",
        "#![allow(LINT)]\n#[warn(LINT)]\npub fn b() {}\n",
        "#[cfg(test)]\nmod a {\n    #[warn(LINT)]\n    fn b() {}\n}\n",
        "#[cfg_attr(not(feature = \"x\"), warn(LINT))]\npub fn b() {}\n",
        "macro_rules! m {\n    () => {\n        #[warn(LINT)]\n        pub fn b() {}\n    };\n}\nm!();\n",
    ] {
        assert!(case(lib, &[], &[]), "{lib}");
    }
    for lib in [
        "#[allow(LINT)]\npub fn b() {}\n",
        "#[warn(LINT)]\n#[allow(LINT)]\npub fn b() {}\n",
        "// #[warn(LINT)]\npub fn b() {}\n",
        "#[cfg_attr(feature = \"x\", warn(LINT))]\npub fn b() {}\n",
        "#[cfg(feature = \"x\")]\n#[warn(LINT)]\npub fn b() {}\n",
        "macro_rules! m {\n    () => {\n        #[warn(LINT)]\n        pub fn b() {}\n    };\n}\n",
    ] {
        assert!(!case(lib, &[], &[]), "{lib}");
    }
    let warned = "#[warn(LINT)]\npub fn b() {}\n";
    for (lib, more, args, refused) in [
        ("pub mod m;\n", ("src/m.rs", warned), &[][..], true),
        ("#[warn(LINT)]\npub mod m;\n", ("src/m.rs", ""), &[], true),
        // The module's own attribute is on it after that of its `mod`.
        ("#[warn(LINT)]\npub mod m;\n", ("src/m.rs", "#![allow(LINT)]\n"), &[], false),
        ("#[cfg(feature = \"x\")]\npub mod m;\n", ("src/m.rs", warned), &[], false),
        // No crate has it.
        ("", ("src/m.rs", warned), &[], false),
        // Each crate by itself.
        ("", ("src/main.rs", "#![warn(LINT)]\nfn main() {}\n"), &[], true),
        ("", ("tests/t.rs", warned), &[], true),
        ("#![allow(LINT)]\n", ("tests/t.rs", ""), &on, true),
        ("#![allow(LINT)]\n", ("tests/t.rs", "#![allow(LINT)]\n"), &on, false),
    ] {
        assert_eq!(case(lib, &[more], args), refused, "{lib}{more:?}");
    }
}

/// What a run on a change reads says it too, also where the attribute is in a file that didn't change.
#[test]
fn base_refuses_an_unknown_group_that_an_attribute_asks_for() {
    let d = Dir::new();
    d.write("Cargo.toml", PACKAGE);
    d.write("src/lib.rs", "pub mod m;\n");
    d.write("src/m.rs", "#[warn(clippy::arbitrary_source_item_ordering)]\npub fn b() {}\n");
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "base"]);
    assert_eq!(read(&d.nagz(&["--base", "main"])).1, Some(0));
    d.write("clippy.toml", "module-items-ordered-within-groupings = [\"nope\"]\n");
    let (_, code, errors) = read(&d.nagz(&["--base", "main"]));
    assert_eq!((code, errors.len()), (Some(4), 1), "{errors:?}");
}

/// A test's data, or another tool's: cargo never reads it.
#[test]
fn a_broken_manifest_that_no_member_has_is_a_warning() {
    let manifest = format!("{PACKAGE}[workspace]\n");
    let files =
        [("Cargo.toml", manifest.as_str()), ("src/lib.rs", ""), ("tests/data/bad/Cargo.toml", "[package"), ("tests/data/bad/a.rs", "")];
    let (_, code, errors) = run(&files, &[]);
    assert_eq!((code, errors), (Some(0), vec![]));
}

#[test]
fn a_file_that_nests_too_deep_is_an_error() {
    let deep = |open: &str, n: usize, close: &str| format!("pub fn f() {{ {}0{} }}\n", open.repeat(n), close.repeat(n));
    let modules = format!("{}{}", "mod a {".repeat(3_000), "}".repeat(3_000));
    let argument = format!("pub fn f() {{ println!(\"{{}}\", {}0{}); }}\n", "(".repeat(3_000), ")".repeat(3_000));
    for text in [deep("(", 3_000, ")"), deep("{", 2_000, "}"), deep("(", 200_000, ")"), modules, argument] {
        let files = [("Cargo.toml", PACKAGE), ("src/lib.rs", "mod m;\n"), ("src/m.rs", text.as_str())];
        let (found, code, errors) = run(&files, &[]);
        assert_eq!((found.len(), code, errors.len()), (0, Some(4), 1), "{} {errors:?}", &text[..40]);
        assert!(errors[0].starts_with("src/m.rs wasn't checked: its code nests too deep"), "{errors:?}");
        // No crate has it.
        let files = [("Cargo.toml", PACKAGE), ("src/lib.rs", ""), ("src/m.rs", text.as_str())];
        assert_eq!(run(&files, &[]).1, Some(0));
    }
    let files = [("Cargo.toml", PACKAGE), ("src/lib.rs", &deep("(", 150, ")"))];
    assert_eq!(run(&files, &[]).1, Some(0));
}

#[test]
fn a_tree_named_dot_hands_a_parent_s_allow_down() {
    let d = Dir::new();
    d.write("Cargo.toml", MANIFEST);
    d.write("src/lib.rs", "pub mod a;\n");
    d.write("src/a.rs", "#![allow(clippy::unwrap_used)]\nmod b;\n");
    d.write("src/a/b.rs", "pub fn f(o: Option<u8>) -> u8 { o.unwrap() }\n");
    let out = Command::new(env!("CARGO_BIN_EXE_nagz")).args(EVERY).arg(".").current_dir(&d.0).output().expect("nagz runs");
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
    // A lint or a group by name, as rustc takes it, and no name at all.
    // A name that is no ported lint and no group is refused, as `--force-warn` does: a typo, a lint nagz doesn't port.
    for name in ["clippy::unread_literal", "clippy::or_fun_call", "clippy::groups"] {
        for args in [&["-D", name][..], &["-W", name], &["-A", name], &["-F", name]] {
            assert_eq!(d.nagz(args).status.code(), Some(2), "{args:?}");
        }
        assert_eq!(d.nagz(&[&format!("-D{name}")]).status.code(), Some(2), "-D{name}");
    }
    assert_eq!(d.nagz(&["-D", "clippy::pedantic"]).status.code(), Some(0));
    // `unused_rounding` is in `nursery`, and `box_collection` in `perf`.
    assert_eq!(d.nagz(&["-D", "clippy::nursery"]).status.code(), Some(0));
    assert_eq!(d.nagz(&["-D", "clippy::perf"]).status.code(), Some(0));
    assert_eq!(d.nagz(&["-D", "clippy::cargo"]).status.code(), Some(0));
    assert_eq!(d.nagz(&["-Wclippy::restriction"]).status.code(), Some(0));
    assert_eq!(d.nagz(&["-Aclippy::all"]).status.code(), Some(0));
    // `-é` has a character across its second byte.
    assert_eq!(d.nagz(&["-é"]).status.code(), Some(2));
    assert_eq!(d.nagz(&["-D", "clippy::unwrap_used"]).status.code(), Some(1));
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

const PACKAGE: &str = "[package]\nname = \"a\"\nedition = \"2024\"\n";
const DENY_UNWRAP: &str = "[package]\nname = \"a\"\nedition = \"2024\"\n[lints.clippy]\nunwrap_used = \"deny\"\n";
const BOOL: &str = "pub fn f(c: bool) -> bool { if c { true } else { false } }\n";
const UNWRAP: &str = "pub fn f(o: Option<u8>) -> u8 { o.unwrap() }\n";

/// The findings of `nagz . <args>` on a tree of `files`, as `<level> <lint> <path>:<line>`, sorted, with its exit code and
/// what it says of files it didn't check.
fn run(files: &[(&str, &str)], args: &[&str]) -> (Vec<String>, Option<i32>, Vec<String>) {
    let d = Dir::new();
    for (path, text) in files {
        d.write(path, text);
    }
    read(&d.nagz(args))
}

/// What [`run`] gives of `out`.
fn read(out: &Output) -> (Vec<String>, Option<i32>, Vec<String>) {
    let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let lines: Vec<&str> = stdout.lines().collect();
    let found = lines.windows(3).filter_map(|w| {
        let (level, _) = w[0].split_once(": ")?;
        let (path, _) = w[1].trim_start().strip_prefix("--> ")?.rsplit_once(':')?;
        let lint = w[2].split('`').nth(1)?.trim_start_matches("clippy::");
        Some(format!("{level} {lint} {path}"))
    });
    let mut found: Vec<String> = found.collect();
    found.sort();
    let errors = stderr.lines().filter_map(|l| l.strip_prefix("error: ")).map(String::from).collect();
    (found, out.status.code(), errors)
}

/// What real `cargo clippy --all-targets` 1.100.1 gives for `files` of the lints nagz has (2026-12-20), and whether it fails.
fn same_as_clippy(files: &[(&str, &str)], args: &[&str], want: &[&str], fails: bool) {
    let (found, code, errors) = run(files, args);
    assert_eq!((found, code, errors), (want.iter().map(ToString::to_string).collect(), Some(i32::from(fails)), vec![]), "{files:#?}");
}

#[test]
fn a_reason_or_a_comment_names_no_lint_for_the_crate_wide_lints() {
    let lib = "#[allow(dead_code, reason = \"silences errors, warnings, and notes\")]\npub unsafe fn f() {}\n\
               #[allow(dead_code /*, warnings, */)]\npub unsafe fn g() {}\n";
    let files = [("Cargo.toml", PACKAGE), ("src/lib.rs", lib)];
    let (f, g) = ("missing_safety_doc src/lib.rs:2", "missing_safety_doc src/lib.rs:4");
    same_as_clippy(&files, &[], &[&format!("warning {f}"), &format!("warning {g}")], false);
    same_as_clippy(&files, &["-D", "warnings"], &[&format!("error {f}"), &format!("error {g}")], true);
    let twice = "#[allow(dead_code, reason = \"silences errors, warnings, and notes\")]\n#[path = \"m.rs\"]\nmod a;\n\
                 #[path = \"m.rs\"]\nmod b;\n";
    let files = [("Cargo.toml", PACKAGE), ("src/lib.rs", twice), ("src/m.rs", "")];
    same_as_clippy(&files, &["-D", "warnings"], &["error duplicate_mod src/lib.rs:1"], true);
}

/// #166. The `cfg`s that a file inherits from its `mod`s count too, when a module after its tests is left out here.
#[test]
fn an_item_after_the_tests_past_a_module_that_is_left_out_is_a_finding_where_the_file_is_built() {
    let (off, here) = if cfg!(windows) { ("unix", "windows") } else { ("windows", "unix") };
    let part = format!("#[cfg(test)]\nmod tests {{}}\n#[cfg({off})]\nmod c {{}}\npub fn f() {{}}\n");
    let check = |lib: String, path: &str, reported: bool| {
        let want = format!("warning items_after_test_module {path}:2");
        let files = [("Cargo.toml", PACKAGE), ("src/lib.rs", lib.as_str()), (path, part.as_str()), ("src/other.rs", "")];
        same_as_clippy(&files, &[], &[want.as_str()][..usize::from(reported)], false);
    };
    check("pub mod part;\n".into(), "src/part.rs", true);
    check(format!("#[cfg({here})]\npub mod part;\n"), "src/part.rs", true);
    check(format!("#[cfg({off})]\npub mod part;\n"), "src/part.rs", false);
    check(format!("#[cfg({off})]\npub mod a {{\n    pub mod part;\n}}\n"), "src/a/part.rs", false);
    check(format!("#[cfg_attr({here}, cfg({off}))]\npub mod part;\n"), "src/part.rs", false);
    // Only a build for another target looks for it there.
    check(format!("#[cfg_attr({off}, path = \"part.rs\")]\npub mod other;\n"), "src/part.rs", false);
    check(format!("#[cfg_attr({here}, path = \"other.rs\")]\npub mod part;\n"), "src/part.rs", false);
    // One of two `mod`s is enough.
    check(format!("#[cfg({off})]\npub mod part;\n#[cfg({here})]\n#[path = \"part.rs\"]\npub mod b;\n"), "src/part.rs", true);
    // The file that loads it is left out, not its `mod`.
    let files = [
        ("Cargo.toml", PACKAGE),
        ("src/lib.rs", &format!("#[cfg({off})]\npub mod a;\n")),
        ("src/a.rs", "pub mod part;\n"),
        ("src/a/part.rs", &part),
    ];
    same_as_clippy(&files, &[], &[], false);
}

#[test]
fn a_crate_that_leaves_code_out_gives_it_no_level() {
    let tests = "pub fn k() {}\n#[cfg(test)]\nmod tests {\n#[test]\nfn t() { Some(1).unwrap(); }\n}\n";
    // The build script has `m` without its tests.
    let files = [
        ("Cargo.toml", DENY_UNWRAP),
        ("src/lib.rs", "#![cfg_attr(test, allow(clippy::unwrap_used))]\npub mod m;\n"),
        ("build.rs", "#[path = \"src/m.rs\"]\nmod m;\nfn main() { m::k() }\n"),
        ("src/m.rs", tests),
    ];
    same_as_clippy(&files, &[], &[], false);
    // The integration test never has code for builds that aren't tests.
    let files = [
        ("Cargo.toml", DENY_UNWRAP),
        ("src/lib.rs", "#![allow(clippy::unwrap_used)]\npub mod m;\n"),
        ("tests/t.rs", "#[path = \"../src/m.rs\"]\nmod m;\n"),
        ("src/m.rs", "#[cfg(not(test))]\npub fn k(o: Option<u8>) -> u8 { o.unwrap() }\n"),
    ];
    same_as_clippy(&files, &[], &[], false);
    // A crate-wide lint.
    let files = [
        ("Cargo.toml", PACKAGE),
        ("src/lib.rs", "#![allow(clippy::all)]\npub mod m;\n"),
        ("src/main.rs", "#![deny(clippy::all)]\n#[cfg(not(test))]\npub mod m;\nfn main() {}\n"),
        ("src/m.rs", "#[cfg(test)]\npub unsafe fn f() {}\n"),
    ];
    same_as_clippy(&files, &[], &[], false);
    // A `cfg` that no build has, and one on a macro's call.
    let files = [
        ("Cargo.toml", PACKAGE),
        ("src/lib.rs", "#![deny(clippy::needless_bool)]\n#[cfg(miri)]\npub mod m;\n"),
        ("src/main.rs", "mod m;\nfn main() { m::f(true); }\n"),
        ("src/m.rs", BOOL),
    ];
    same_as_clippy(&files, &[], &["warning needless_bool src/m.rs:1"], false);
    let call = "#![cfg_attr(test, deny(clippy::dbg_macro))]\npub fn f() {\n#[cfg(not(test))]\ndbg!(1);\n}\n";
    same_as_clippy(&[("Cargo.toml", PACKAGE), ("src/lib.rs", call)], &[], &[], false);
}

const FEATURES: &str = "[features]\ndefault = [\"on\"]\non = []\noff = []\n";
const LOAD: &str = "#[path = \"../src/m.rs\"]\nmod m;\n";

/// Every cell of the table in `src/builds.rs`: a library that denies a lint and a test that allows it load one file, each
/// under a `cfg` of its own. Clippy's answers are those of a Unix machine.
#[test]
fn a_file_has_the_level_of_each_crate_that_has_it_or_may() {
    let manifest = format!("{PACKAGE}{FEATURES}");
    let unsafe_fn = format!("{UNWRAP}pub unsafe fn g() {{}}\n");
    // Whether the library has the file, without `cfg(test)` and with it, is all that counts: the test gives no finding.
    let (yes, perhaps, no) =
        (["not(miri)", "not(test)", "test"], ["unix", "feature = \"on\"", "any(test, feature = \"on\")"], ["miri", "any()"]);
    for of_test in yes.iter().chain(&perhaps).chain(&no) {
        for of_lib in yes.iter().chain(&perhaps).chain(&no) {
            let lib = format!("#![deny(clippy::unwrap_used, clippy::missing_safety_doc)]\n#[cfg({of_lib})]\npub mod m;\n");
            let test = format!("#![allow(clippy::unwrap_used, clippy::all)]\n#[cfg({of_test})]\n{LOAD}");
            let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", &lib), ("tests/t.rs", &test), ("src/m.rs", &unsafe_fn)];
            // No build has the file: clippy has nothing, and nagz has findings only where it is asked for them.
            let nobody = no.contains(of_lib) && (no.contains(of_test) || *of_test == "not(test)");
            let unwrap = "error unwrap_used src/m.rs:1";
            if nobody {
                same_as_clippy(&files, &[], &[], false);
                assert!(run(&files, &["--check-cfg-off"]).0.contains(&unwrap.to_string()), "{files:#?}");
            } else if no.contains(of_lib) {
                same_as_clippy(&files, &[], &[], false);
            } else {
                same_as_clippy(&files, &[], &["error missing_safety_doc src/m.rs:2", unwrap], true);
            }
        }
    }
}

/// Code that is known to be off here is left to clippy, and all of it is checked where the table or the command line asks for it.
#[test]
fn code_that_is_off_is_checked_where_it_is_asked_for() {
    let off = if cfg!(windows) { "unix" } else { "windows" };
    let asks = "[workspace.metadata.nagz]\ncheck-cfg-off = true\n";
    let refuses = "[package.metadata.nagz]\ncheck-cfg-off = false\n";
    let script = "fn main() {}\n";
    let unwrap = "error unwrap_used src/lib.rs:2";
    let base = format!("{DENY_UNWRAP}[lints.rust]\nunexpected_cfgs = \"allow\"\n[features]\non = []\ndefault = [\"on\"]\noff = []\n");
    let all = |cfg: &str| format!("#[cfg({cfg})]\n{UNWRAP}");
    // Known to be off, by a target, a feature, a name that nothing sets, or no name.
    for cfg in [off, "feature = \"off\"", "not(feature = \"on\")", "miri", "any()", "has_x", "not(debug_assertions)"] {
        let lib = all(cfg);
        same_as_clippy(&[("Cargo.toml", &base), ("src/lib.rs", &lib)], &[], &[], false);
        same_as_clippy(&[("Cargo.toml", &base), ("src/lib.rs", &lib)], &["--check-cfg-off"], &[unwrap], true);
        same_as_clippy(&[("Cargo.toml", &format!("{base}{asks}")), ("src/lib.rs", &lib)], &[], &[unwrap], true);
        let refused = format!("{base}{refuses}");
        same_as_clippy(&[("Cargo.toml", &refused), ("src/lib.rs", &lib)], &[], &[], false);
        // The command line adds to the table, as `--preview` does.
        same_as_clippy(&[("Cargo.toml", &refused), ("src/lib.rs", &lib)], &["--check-cfg-off"], &[unwrap], true);
    }
    // An example has no build with `cfg(test)`, and an integration test no other.
    let example = [
        ("Cargo.toml", base.as_str()),
        ("examples/e.rs", &format!("fn main() {{}}\n#[cfg(test)]\n#[path = \"x/m.rs\"]\nmod m;\n#[test]\n{UNWRAP}")),
        ("examples/x/m.rs", UNWRAP),
    ];
    same_as_clippy(&example, &[], &[], false);
    assert_eq!(run(&example, &["--check-cfg-off"]).0.len(), 2);
    let test = [("Cargo.toml", base.as_str()), ("src/lib.rs", ""), ("tests/t.rs", &all("not(test)"))];
    same_as_clippy(&test, &[], &[], false);
    // Nagz can't tell of the panic strategy, a target's feature and a name that a build script may set.
    for cfg in ["panic = \"abort\"", "target_feature = \"avx\"", "feature = \"on\"", "any(debug_assertions, any())"] {
        same_as_clippy(&[("Cargo.toml", &base), ("src/lib.rs", &all(cfg))], &[], &[unwrap], true);
    }
    same_as_clippy(&[("Cargo.toml", &base), ("build.rs", script), ("src/lib.rs", &all("has_x"))], &[], &[unwrap], true);
    let bad = format!("{base}[package.metadata.nagz]\ncheck-cfg-off = 1\n");
    let (_, code, _) = run(&[("Cargo.toml", &bad), ("src/lib.rs", "")], &[]);
    assert_eq!(code, Some(4));
}

/// `f` with an `unwrap` under each of `cfgs`, on every second line from line 2.
fn unwraps_under(cfgs: &[&str]) -> String {
    let code = |(n, cfg): (usize, &&str)| format!("#[cfg({cfg})]\npub fn f{n}(o: Option<u8>) -> u8 {{ o.unwrap() }}\n");
    cfgs.iter().enumerate().map(code).collect()
}

/// The lines of `src/lib.rs`, or of the file `of`, that [`unwraps_under`]'s findings are on, in a run with `vars` on the directory `root`.
fn lines_with(files: &[(&str, &str)], root: &str, of: &str, vars: &[(&str, &str)]) -> Vec<u32> {
    let d = Dir::new();
    for (path, text) in files {
        d.write(path, text);
    }
    // A directory is given from this one.
    let home = d.0.join("home").display().to_string();
    let vars = vars.iter().map(|&(key, value)| (key, if key == "CARGO_HOME" { home.as_str() } else { value }));
    let (found, _, errors) = read(&d.nagz_with(root, &[], vars));
    assert_eq!(errors, [""; 0], "{files:#?}");
    let mut lines: Vec<u32> = found.iter().filter_map(|f| f.strip_prefix(&format!("error unwrap_used {of}:"))?.parse().ok()).collect();
    lines.sort_unstable();
    lines
}

/// A build script may set any name and any feature of its package, and what it prints may come from another crate. The target's
/// names aren't its to set. As real clippy 1.100.1 has it for a script that prints what is asked for (2026-12-24).
#[test]
fn a_build_script_may_turn_on_any_name_and_any_feature_of_its_package() {
    let off = if cfg!(windows) { "unix" } else { "windows" };
    let manifest = format!("{DENY_UNWRAP}[features]\nfast = []\n[workspace]\nmembers = [\"m\"]\n");
    let lib = unwraps_under(&["feature = \"fast\"", "docsrs", "loom", "coverage", off, "any()"]);
    let member = manifest.replace("\"a\"", "\"m\"").replace("[workspace]\nmembers = [\"m\"]\n", "");
    let script = "fn main() {\n    helper::print();\n}\n";
    let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", &lib), ("m/Cargo.toml", &member), ("m/src/lib.rs", &lib)];
    let with = [&files[..], &[("build.rs", script)]].concat();
    assert_eq!(lines_with(&files, "", "src/lib.rs", &[]), [0; 0]);
    assert_eq!(lines_with(&with, "", "src/lib.rs", &[]), [2, 4, 6, 8]);
    assert_eq!(lines_with(&with, "", "m/src/lib.rs", &[]), [0; 0]);
}

/// The flags for rustc set the names that they say and no others, wherever they come from: cargo's configuration, the one in
/// `CARGO_HOME` too, and each variable. As real clippy 1.100.1 has it (2026-12-24).
#[test]
fn a_flag_turns_on_the_name_that_it_sets() {
    let manifest = format!("{DENY_UNWRAP}[features]\nfast = []\nslow = []\n[workspace]\n");
    let lib = unwraps_under(&["has_x", "loom", "feature = \"fast\"", "feature = \"slow\""]);
    let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", &lib)];
    let lines = |more: &[(&str, &str)], vars: &[(&str, &str)]| lines_with(&[&files[..], more].concat(), "", "src/lib.rs", vars);
    assert_eq!(lines(&[], &[]), [0; 0]);
    let config = |text: &str| lines(&[(".cargo/config.toml", text)], &[]);
    assert_eq!(config("[build]\nrustflags = [\"--cfg\", \"loom\"]\n"), [4]);
    assert_eq!(config("[build]\nrustflags = [\"--cfg\", 'feature=\"fast\"']\n"), [6]);
    assert_eq!(config("[target.'cfg(all())']\nrustflags = \"--cfg has_x -Dwarnings\"\n"), [2]);
    assert_eq!(config("[build]\njobs = 2\n"), [0; 0]);
    let home = [("home/config.toml", "[build]\nrustflags = [\"--cfg=has_x\"]\n")];
    assert_eq!(lines(&home, &[("CARGO_HOME", "home")]), [2]);
    assert_eq!(lines(&home, &[]), [0; 0]);
    for (key, value) in [
        ("RUSTFLAGS", "--cfg has_x"),
        ("CARGO_ENCODED_RUSTFLAGS", "--cfg\u{1f}has_x"),
        ("CARGO_BUILD_RUSTFLAGS", "--cfg=has_x"),
        ("CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS", "--cfg has_x"),
    ] {
        assert_eq!(lines(&[], &[(key, value)]), [2], "{key}");
    }
    assert_eq!(lines(&[], &[("RUSTFLAGS", "--cfg feature=\"slow\"")]), [8]);
    assert_eq!(lines(&[], &[("RUSTC_WRAPPER", "sccache")]), [0; 0]);
    assert_eq!(lines(&[], &[("RUSTC_WRAPPER", "./wrap.sh")]), [2, 4, 6, 8]);
}

/// The `dev` profile of the workspace decides `debug_assertions`, and what else may say otherwise leaves both. As real clippy 1.100.1 has it
/// (2026-12-31): where both lines are named, it has one of them.
#[test]
fn the_profile_of_the_workspace_decides_debug_assertions() {
    let lib = unwraps_under(&["debug_assertions", "not(debug_assertions)"]);
    let (on, off, unknown) = (&[2][..], &[4][..], &[2, 4][..]);
    let dev = |more: &str| format!("[profile.dev{more}]\ndebug-assertions = false\n");
    let lines = |profile: &str, more: &[(&str, &str)], vars: &[(&str, &str)]| {
        let manifest = format!("{DENY_UNWRAP}[workspace]\n{profile}");
        lines_with(&[&[("Cargo.toml", manifest.as_str()), ("src/lib.rs", &lib)], more].concat(), "", "src/lib.rs", vars)
    };
    for (profile, want) in [
        (String::new(), on),
        (dev(""), off),
        ("[profile.dev]\nopt-level = 3\n".into(), on),
        // Not the profile of `cargo clippy`, for its tests neither.
        ("[profile.test]\ndebug-assertions = false\n[profile.release]\ndebug-assertions = false\n".into(), on),
        // Of no member.
        (dev(".package.\"*\""), on),
        (dev(".package.other"), on),
        (dev(".package.a"), unknown),
        (dev(".build-override"), unknown),
        ("[profile.dev]\ndebug-assertions = true\n[profile.dev.package.a]\ndebug-assertions = true\n".into(), on),
    ] {
        assert_eq!(lines(&profile, &[], &[]), want, "{profile}");
        // rustc refuses a build script that sets it.
        assert_eq!(lines(&profile, &[("build.rs", "fn main() {}\n")], &[]), want, "{profile} with a build script");
    }
    for (config, want) in [
        (dev(""), unknown),
        ("[profile.dev]\ndebug-assertions = true\n".into(), on),
        ("[build]\nrustflags = [\"-O\"]\n".into(), unknown),
        ("[build]\nrustflags = [\"-Cdebug-assertions=off\"]\n".into(), unknown),
        ("[build]\nrustflags = [\"--cfg\", \"has_x\"]\n".into(), on),
        ("[build]\nrustc-wrapper = \"./wrap.sh\"\n".into(), unknown),
        ("include = [\"b.toml\"]\n".into(), unknown),
    ] {
        assert_eq!(lines("", &[(".cargo/config.toml", &config)], &[]), want, "{config}");
    }
    assert_eq!(lines("", &[], &[("CARGO_PROFILE_DEV_DEBUG_ASSERTIONS", "false")]), unknown);
    assert_eq!(lines("", &[], &[("RUSTFLAGS", "-Copt-level=1")]), unknown);
}

/// The profile of a member counts for nothing, and in a member's directory the workspace above has the one that does.
#[test]
fn the_profile_of_another_manifest_than_the_root_s_is_not_known() {
    let lib = unwraps_under(&["debug_assertions", "not(debug_assertions)"]);
    let off = "[profile.dev]\ndebug-assertions = false\n";
    let a = format!("{DENY_UNWRAP}{off}");
    let files = |root: &'static str| [("Cargo.toml", root), ("a/Cargo.toml", a.as_str()), ("a/src/lib.rs", lib.as_str())];
    let member = files("[workspace]\nmembers = [\"a\"]\n");
    assert_eq!(lines_with(&member, "", "a/src/lib.rs", &[]), [2]);
    assert_eq!(lines_with(&member, "a", "src/lib.rs", &[]), [2, 4]);
    // One that the workspace leaves out has its own.
    let excluded = files("[package]\nname = \"r\"\n[lib]\npath = \"r.rs\"\n[workspace]\nexclude = [\"a\"]\n");
    let excluded = [&excluded[..], &[("r.rs", "")]].concat();
    assert_eq!(lines_with(&excluded, "a", "src/lib.rs", &[]), [4]);
}

/// A change of the profile changes which code is there, in files that it doesn't touch.
#[test]
fn a_change_of_the_profile_reaches_the_code_that_it_turns_on() {
    let d = Dir::new();
    d.write("Cargo.toml", DENY_UNWRAP);
    d.write("src/lib.rs", &unwraps_under(&["debug_assertions", "not(debug_assertions)"]));
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "base"]);
    d.write("Cargo.toml", &format!("{DENY_UNWRAP}[profile.dev]\ndebug-assertions = false\n"));
    assert_eq!(read(&d.nagz(&["--base", "main"])).0, ["error unwrap_used src/lib.rs:4"]);
}

/// A file that something else than its `mod` loads is in the builds of that too, and so are those that it loads. As real clippy
/// 1.100.1 has it (2026-12-24).
#[test]
fn a_file_that_is_loaded_in_another_way_too_is_not_off_with_its_mod() {
    let off = if cfg!(windows) { "unix" } else { "windows" };
    let manifest = format!("{DENY_UNWRAP}[workspace]\n");
    let gated = format!("#[cfg({off})]\nmod m;\n");
    let renamed = format!("#[cfg({off})]\n#[path = \"m.rs\"]\nmod w;\n");
    let found = |lib: &str, more: &[(&str, &str)], of: &str| {
        let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", lib), ("src/m.rs", UNWRAP), ("src/other.rs", UNWRAP)];
        lines_with(&[&files[..], more].concat(), "", of, &[])
    };
    assert_eq!(found(&gated, &[], "src/m.rs"), [0; 0]);
    let load = "macro_rules! load { () => { pub mod m; } }\nload!();\n";
    let name = "macro_rules! load { ($n:ident) => { pub mod $n; } }\nload!(m);\n";
    for (lib, more) in [
        (format!("{gated}pub mod n {{ include!(\"m.rs\"); }}\n"), &[][..]),
        (format!("{gated}pub mod n {{ include!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/src/m.rs\")); }}\n"), &[]),
        (gated.clone(), &[("tests/t.rs", "include!(\"../src/m.rs\");\n")]),
        (format!("{load}{renamed}"), &[]),
        (format!("{name}{renamed}"), &[]),
        (format!("{gated}pub fn g() {{ #[path = \"m.rs\"] mod q; q::f(None); }}\n"), &[]),
    ] {
        assert_eq!(found(&lib, more, "src/m.rs"), [1], "{lib}");
    }
    // One that includes another file, or a text, says nothing of this one.
    let others = format!("{gated}pub mod n {{ include!(\"other.rs\"); }}\npub const T: &str = include_str!(\"m.rs\");\n");
    assert_eq!(found(&others, &[], "src/m.rs"), [0; 0]);
    // What the file loads comes with it.
    let below = [("src/m.rs", "pub mod k;\n"), ("src/m/k.rs", ""), ("src/k.rs", UNWRAP)];
    let lib = format!("{gated}#[cfg({off})]\nmod k;\npub mod n {{ include!(\"m.rs\"); }}\n");
    assert_eq!(found(&lib, &below, "src/k.rs"), [1]);
}

/// The lints that look at a whole crate leave out what is off by default too, and what another way to load a file may turn on they
/// don't. As real clippy 1.100.1 has it (2026-12-24).
#[test]
fn the_crate_wide_lints_leave_out_what_is_off() {
    let off = if cfg!(windows) { "unix" } else { "windows" };
    let manifest = format!("{PACKAGE}[lints.clippy]\nmodule_inception = \"warn\"\nunused_async = \"warn\"\n[workspace]\n");
    let m = "pub unsafe fn f() {}\npub mod x {\n    pub mod x {}\n}\nasync fn g() {}\npub fn h() { drop(g()); }\n";
    let twice = "#[path = \"t.rs\"]\npub mod a;\n#[path = \"t.rs\"]\npub mod b;\n";
    let run_with = |lib: &str, args: &[&str]| {
        let twice_m = format!("{m}{twice}");
        run(&[("Cargo.toml", &manifest), ("src/lib.rs", lib), ("src/m/mod.rs", &twice_m), ("src/m/t.rs", "")], args).0
    };
    let gated = format!("#[cfg({off})]\npub mod m;\n");
    let want = [
        "warning duplicate_mod src/m/mod.rs:7",
        "warning missing_safety_doc src/m/mod.rs:1",
        "warning module_inception src/m/mod.rs:3",
        "warning unused_async src/m/mod.rs:5",
    ];
    assert_eq!(run_with("pub mod m;\n", &[]), want);
    assert_eq!(run_with(&gated, &[]), [""; 0]);
    assert_eq!(run_with(&gated, &["--check-cfg-off"]), want);
    // Clippy has the fourth here too: nagz doesn't say who uses a function of a file that is included.
    assert_eq!(run_with(&format!("{gated}pub mod n {{ include!(\"m/mod.rs\"); }}\n"), &[]), want[..3]);
}

/// A predicate with a comma after its last part is the one without it. As real clippy 1.100.1 has it (2026-12-24).
#[test]
fn a_comma_at_the_end_of_a_cfg_changes_nothing() {
    let (on, off) = if cfg!(windows) { ("windows", "unix") } else { ("unix", "windows") };
    let manifest = format!("{DENY_UNWRAP}[features]\ndefault = [\"fast\"]\nfast = []\nslow = []\n[workspace]\n");
    let cfgs = [
        &format!("{on},"),
        "test,",
        "feature = \"fast\",",
        &format!("all({on},),"),
        &format!("not({off},)"),
        &format!("r#{on}"),
        &format!("{off},"),
        "feature = \"slow\",",
        "any(),",
    ];
    let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", &unwraps_under(&cfgs))];
    assert_eq!(lines_with(&files, "", "src/lib.rs", &[]), [2, 4, 6, 8, 10, 12]);
    // The same for a file's own `cfg`s, and those that a `cfg_attr` gives.
    let lib = format!("#[cfg({on},)]\nmod m;\n#[cfg_attr({on}, cfg(test,),)]\n{UNWRAP}#[cfg_attr({on}, cfg({off},),)]\n{UNWRAP}");
    let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", &lib), ("src/m.rs", UNWRAP)];
    assert_eq!(lines_with(&files, "", "src/m.rs", &[]), [1]);
    assert_eq!(lines_with(&files, "", "src/lib.rs", &[]), [4]);
}

/// A feature that a package not read here may turn on isn't known to be off. As real clippy 1.100.1 has it (2026-12-24).
#[test]
fn a_feature_that_an_unseen_package_may_turn_on_is_not_off() {
    let x = "[features]\nx = []\n";
    let named = |name: &str, more: &str| format!("{}{more}", DENY_UNWRAP.replace("\"a\"", &format!("\"{name}\"")));
    let (lib, a) = (unwraps_under(&["feature = \"x\""]), named("a", x));
    // Run in a member's directory, where the workspace has another member that asks for it.
    let b = named("b", "[dependencies]\na = { path = \"../a\", features = [\"x\"] }\n");
    let members = [
        ("Cargo.toml", "[workspace]\nresolver = \"3\"\nmembers = [\"a\", \"b\"]\n"),
        ("a/Cargo.toml", &a),
        ("a/src/lib.rs", &lib),
        ("b/Cargo.toml", &b),
        ("b/src/lib.rs", ""),
    ];
    assert_eq!(lines_with(&members, "a", "src/lib.rs", &[]), [2]);
    // All of the workspace says who asks for what.
    let alone = [&members[..3], &[("b/Cargo.toml", "[package]\nname = \"b\"\n"), ("b/src/lib.rs", "")]].concat();
    assert_eq!(lines_with(&alone, "", "a/src/lib.rs", &[]), [0; 0]);
    assert_eq!(lines_with(&members, "", "a/src/lib.rs", &[]), [2]);
    // A package outside of the root that comes back into it.
    let root = named("r", "[workspace]\nmembers = [\"a\"]\n[dependencies]\no = { path = \"../o\" }\n");
    let outside = [
        ("w/Cargo.toml", root.as_str()),
        ("w/src/lib.rs", ""),
        ("w/a/Cargo.toml", &a),
        ("w/a/src/lib.rs", &lib),
        ("o/Cargo.toml", "[package]\nname = \"o\"\n[dependencies]\na = { path = \"../w/a\", features = [\"x\"] }\n"),
        ("o/src/lib.rs", ""),
    ];
    assert_eq!(lines_with(&outside, "w", "a/src/lib.rs", &[]), [2]);
    // One that takes the place of a registry's, which any crate of the registry may ask for more of.
    let patched = named("r", "[workspace]\nmembers = [\"a\"]\n[dependencies]\nz = \"1\"\n[patch.crates-io]\na = { path = \"a\" }\n");
    let patch = [("Cargo.toml", patched.as_str()), ("src/lib.rs", ""), ("a/Cargo.toml", &a), ("a/src/lib.rs", &lib)];
    assert_eq!(lines_with(&patch, "", "a/src/lib.rs", &[]), [2]);
}

/// A member of the workspace that is outside of the directory isn't read, and may turn a feature on. As real clippy 1.100.1 has it
/// (2026-12-24).
#[test]
fn a_member_outside_of_the_directory_may_turn_a_feature_on() {
    let a = format!("{DENY_UNWRAP}[features]\nx = []\n");
    let lib = unwraps_under(&["feature = \"x\"", "has_x"]);
    let b = "[package]\nname = \"b\"\nworkspace = \"../../w\"\n[dependencies]\na = { path = \"../../w/a\", features = [\"x\"] }\n";
    let lines = |members: &str, root: &str, of: &str| {
        let workspace = format!("[workspace]\nresolver = \"3\"\nmembers = [{members}]\n");
        let files = [
            ("w/Cargo.toml", workspace.as_str()),
            ("w/a/Cargo.toml", &a),
            ("w/a/src/lib.rs", &lib),
            ("ext/b/Cargo.toml", b),
            ("ext/b/src/lib.rs", ""),
        ];
        lines_with(&files, root, of, &[])
    };
    assert_eq!(lines("\"a\"", "w", "a/src/lib.rs"), [0; 0]);
    for members in ["\"a\", \"../ext/b\"", "\"a\", \"../ext/*\"", "\"a\", \"a/../../ext/b\""] {
        assert_eq!(lines(members, "w", "a/src/lib.rs"), [2], "{members}");
    }
    // A directory of the workspace that has no manifest of its own.
    let files = [
        ("Cargo.toml", "[workspace]\nresolver = \"3\"\nmembers = [\"crates/a\", \"b\"]\n"),
        ("crates/a/Cargo.toml", &a),
        ("crates/a/src/lib.rs", &lib),
        ("b/Cargo.toml", "[package]\nname = \"b\"\n[dependencies]\na = { path = \"../crates/a\", features = [\"x\"] }\n"),
        ("b/src/lib.rs", ""),
    ];
    assert_eq!(lines_with(&files, "crates", "a/src/lib.rs", &[]), [2]);
    // A package that says which workspace it is in, one in its own directory.
    let inside = format!("{}[features]\nx = []\n", DENY_UNWRAP.replace("[lints", "workspace = \"ws\"\n[lints"));
    let b = "[package]\nname = \"b\"\nworkspace = \"../r/ws\"\n[dependencies]\na = { path = \"../r\", features = [\"x\"] }\n";
    let in_it = b.replace("../r/ws", "../ws").replace("../r\"", "..\"");
    for (members, at, b) in [("\"..\", \"../../b\"", "b", b), ("\"..\", \"../b\"", "r/b", &in_it)] {
        let (manifest, of_b) = (format!("[workspace]\nresolver = \"3\"\nmembers = [{members}]\n"), format!("{at}/Cargo.toml"));
        let files = [
            ("r/Cargo.toml", inside.as_str()),
            ("r/src/lib.rs", &lib),
            ("r/ws/Cargo.toml", &manifest),
            (&of_b, b),
            (&format!("{at}/src/lib.rs"), ""),
        ];
        assert_eq!(lines_with(&files, "r", "src/lib.rs", &[]), [2], "{members}");
    }
    // A workspace that excludes the package, below one that has it.
    let files = [
        ("Cargo.toml", "[workspace]\nresolver = \"3\"\nmembers = [\"in/a\", \"b\"]\n"),
        ("in/Cargo.toml", "[workspace]\nexclude = [\"a\"]\n"),
        ("in/a/Cargo.toml", &a),
        ("in/a/src/lib.rs", &lib),
        ("b/Cargo.toml", "[package]\nname = \"b\"\n[dependencies]\na = { path = \"../in/a\", features = [\"x\"] }\n"),
        ("b/src/lib.rs", ""),
    ];
    assert_eq!(lines_with(&files, "in/a", "src/lib.rs", &[]), [2]);
    // A package that says which workspace it is in, one that isn't above it.
    let says = a.replace("[lints", "workspace = \"../w\"\n[lints");
    let files = [("a/Cargo.toml", says.as_str()), ("a/src/lib.rs", &lib), ("w/Cargo.toml", "[workspace]\nmembers = [\"../a\", \"b\"]\n")];
    assert_eq!(lines_with(&files, "a", "src/lib.rs", &[]), [2]);
}

/// The items of a list of flags are whole arguments, with the blanks in them. As real clippy 1.100.1 has it (2026-12-24).
#[test]
fn a_flag_in_a_list_may_have_blanks() {
    let manifest = format!("{DENY_UNWRAP}[features]\nx = []\ny = []\n[workspace]\n");
    let lib = unwraps_under(&["feature = \"x\"", "feature = \"y\"", "has_x"]);
    let lines = |flags: &str| {
        let config = format!("[build]\nrustflags = {flags}\n");
        lines_with(&[("Cargo.toml", &manifest), ("src/lib.rs", &lib), (".cargo/config.toml", &config)], "", "src/lib.rs", &[])
    };
    assert_eq!(lines("['--cfg', 'feature = \"x\"']"), [2]);
    assert_eq!(lines("['--cfg=feature = \"x\"']"), [2]);
    assert_eq!(lines("['--cfg= has_x']"), [6]);
    assert_eq!(lines("'--cfg has_x'"), [6]);
    // One that nagz can't read may be any.
    assert_eq!(lines("['--cfg', '/* a */ has_x']"), [2, 4, 6]);
}

/// Rarer ways to load a file whose `mod` is off. As real clippy 1.100.1 has it (2026-12-24).
#[test]
fn a_file_that_is_loaded_in_a_rare_way_too_is_not_off_with_its_mod() {
    let off = if cfg!(windows) { "unix" } else { "windows" };
    let manifest = format!("{DENY_UNWRAP}[workspace]\n");
    let gated = format!("#[cfg({off})]\nmod m;\n");
    let renamed = format!("#[cfg({off})]\n#[path = \"m.rs\"]\nmod w;\n");
    let rules = |body: &str, call: &str| format!("macro_rules! load {{ {body} }}\n{call}\n{renamed}");
    for (lib, more) in [
        (format!("{gated}pub mod n {{ use std::include as inc; inc!(\"m.rs\"); }}\n"), None),
        (format!("{gated}pub mod n {{ include /* a */ !(\"m.rs\"); }}\n"), None),
        (format!("{gated}pub mod n {{ include!(\"all.inc\"); }}\n"), Some(("src/all.inc", "include!(\"m.rs\");\n"))),
        (rules("() => { pub mod\tm; }", "load!();"), None),
        (rules("() => { pub mod /* a */\n m; }", "load!();"), None),
        (rules("($n:ident) => { pub mod\n$n; }", "load!(m);"), None),
        (rules("($p:literal) => { #[path  =  $p] pub mod q; }", "load!(\"m.rs\");"), None),
    ] {
        let mut files = vec![("Cargo.toml", manifest.as_str()), ("src/lib.rs", &lib), ("src/m.rs", UNWRAP)];
        files.extend(more);
        assert_eq!(lines_with(&files, "", "src/m.rs", &[]), [1], "{lib}");
    }
}

/// The path that loads a file may lead through a symbolic link, to the file or to its directory.
#[cfg(unix)]
#[test]
fn a_file_that_is_included_through_a_link_is_not_off_with_its_mod() {
    for (link, to, path) in [("src/l.rs", "m.rs", "l.rs"), ("src/d", "../src", "d/m.rs")] {
        let d = Dir::new();
        d.write("Cargo.toml", &format!("{DENY_UNWRAP}[workspace]\n"));
        d.write("src/lib.rs", &format!("#[cfg(windows)]\nmod m;\npub mod n {{ include!(\"{path}\"); }}\n"));
        d.write("src/m.rs", UNWRAP);
        std::os::unix::fs::symlink(to, d.0.join(link)).expect("a link");
        assert_eq!(read(&d.nagz(&[])).0, ["error unwrap_used src/m.rs:1"], "{link}");
    }
}

/// The other side of a change is judged by what loads its files there, whichever packages were read.
#[test]
fn a_change_that_loads_a_file_in_another_way_has_its_findings() {
    let off = if cfg!(windows) { "unix" } else { "windows" };
    let d = Dir::new();
    d.write("Cargo.toml", &format!("{DENY_UNWRAP}[workspace]\nmembers = [\"b\"]\n"));
    d.write("src/lib.rs", &format!("#[cfg({off})]\nmod m;\n"));
    d.write("src/m.rs", UNWRAP);
    d.write("b/Cargo.toml", &DENY_UNWRAP.replace("\"a\"", "\"b\""));
    d.write("b/src/lib.rs", "");
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "base"]);
    d.write("b/src/lib.rs", "include!(\"../../src/m.rs\");\n");
    let (found, ..) = read(&d.nagz(&["--base", "main"]));
    assert_eq!(found, ["error unwrap_used src/m.rs:1"]);
    // And a change of the file alone, which its own package leaves out.
    d.git(&["commit", "-q", "-a", "-m", "include"]);
    d.write("src/m.rs", &format!("{UNWRAP}pub fn g(o: Option<u8>) -> u8 {{ o.unwrap() }}\n"));
    let (found, ..) = read(&d.nagz(&["--base", "HEAD"]));
    assert_eq!(found, ["error unwrap_used src/m.rs:2"]);
}

/// #179: the build that a target leaves the code out of is the only one with the level.
#[test]
fn a_level_of_a_build_that_lacks_the_code_here_gives_no_finding() {
    let off = if cfg!(windows) { "unix" } else { "windows" };
    let lib = |cfg: &str| format!("#[cfg({cfg})]\n#[cfg_attr(not(test), warn(clippy::unwrap_used))]\n{UNWRAP}");
    let want = &["warning unwrap_used src/lib.rs:3"][..];
    let either = format!("any(test, {off})");
    same_as_clippy(&[("Cargo.toml", PACKAGE), ("src/lib.rs", &lib(&either))], &[], &[], false);
    assert_eq!(run(&[("Cargo.toml", PACKAGE), ("src/lib.rs", &lib(&either))], &["--check-cfg-off"]).0, want);
    same_as_clippy(&[("Cargo.toml", PACKAGE), ("src/lib.rs", &lib("any(test, debug_assertions)"))], &[], want, false);
}

/// Review of #343: a file that no build here has, by the `cfg` of its `mod`, is checked with `--check-cfg-off`, and then what this run says of a
/// `cfg_attr` in it counts for nothing, as in a module with its body.
#[test]
fn a_cfg_attr_in_a_file_that_is_off_here_is_not_judged_by_this_run() {
    let (on, off) = if cfg!(windows) { ("windows", "unix") } else { ("unix", "windows") };
    let package = format!("{PACKAGE}[lints.clippy]\ninline_always = \"warn\"\nduplicated_attributes = \"warn\"\n");
    let inline = format!("#[cfg_attr({off}, inline)]\n#[inline(always)]\npub fn f() -> u8 {{\n    1 + 2\n}}\n");
    let args = &["--check-cfg-off"][..];
    let of = |lib: &str, file: &str| run(&[("Cargo.toml", &package), ("src/lib.rs", lib), ("src/a.rs", file)], args).0;
    assert_eq!(of(&format!("#[cfg({off})]\npub mod a;\n"), &inline), [""; 0]);
    assert_eq!(of(&format!("#[cfg({off})]\npub mod a {{\n{inline}}}\n"), ""), [""; 0]);
    let want = ["warning inline_always src/a.rs:2"];
    assert_eq!(of(&format!("#[cfg({on})]\npub mod a;\n"), &inline), want);
    // A build here has it by one of its two `mod`s.
    let twice = format!("#[cfg({off})]\npub mod a;\n#[cfg({on})]\n#[path = \"a.rs\"]\npub mod b;\n");
    assert_eq!(of(&twice, &inline), want);
    // A `mod` and its file.
    let lib = |cfg: &str| format!("#[cfg({cfg})]\n#[allow(dead_code)]\npub mod a;\n");
    let file = format!("#![cfg_attr({on}, allow(dead_code))]\n");
    assert_eq!(of(&lib(off), &file), [""; 0]);
    assert_eq!(of(&lib(on), &file), ["warning duplicated_attributes src/a.rs:1"]);
}

/// #344: two packages have one file, and only one of them has it in a build here. What the `cfg`s say of an item is asked for each of them.
#[test]
fn a_file_of_two_packages_is_judged_by_the_cfgs_of_each() {
    let (on, off) = if cfg!(windows) { ("windows", "unix") } else { ("unix", "windows") };
    let root = "[workspace]\nresolver = \"3\"\nmembers = [\"a\", \"b\"]\n";
    let package = |name: &str, level: &str| {
        format!(
            "[package]\nname = \"{name}\"\nedition = \"2024\"\n[lints.clippy]\nignore_without_reason = \"{level}\"\ninline_always = \"{level}\"\n"
        )
    };
    let (a, b) = (package("a", "warn"), package("b", "deny"));
    let lib = |cfg: &str| format!("#[cfg({cfg})]\n#[path = \"../../s.rs\"]\npub mod s;\n");
    let ignored = format!("#[test]\n#[cfg_attr({on}, ignore)]\nfn t() {{}}\n");
    let inline = format!("#[cfg_attr({on}, inline(always))]\npub fn f() -> u8 {{\n    1 + 2\n}}\n");
    // What a macro of the file writes is asked about in the same way.
    let written = format!(
        "macro_rules! m {{\n    () => {{\n        #[test]\n        #[cfg_attr({on}, ignore)]\n        fn t() {{}}\n    }};\n}}\nm!();\n"
    );
    for (file, found) in
        [(&ignored, "ignore_without_reason s.rs:2"), (&inline, "inline_always s.rs:1"), (&written, "ignore_without_reason s.rs:4")]
    {
        for (of_a, of_b, level) in [(off, on, "error"), (on, off, "warning")] {
            let (of_a, of_b) = (lib(of_a), lib(of_b));
            let files = [
                ("Cargo.toml", root),
                ("a/Cargo.toml", &a),
                ("a/src/lib.rs", &of_a),
                ("b/Cargo.toml", &b),
                ("b/src/lib.rs", &of_b),
                ("s.rs", file),
            ];
            assert_eq!(run(&files, &["--check-cfg-off"]).0, [format!("{level} {found}")], "{file}");
        }
    }
}

/// Found by the property test (seed 3): a derive that a `cfg_attr` doesn't give here writes nothing after the test module.
#[test]
fn a_derive_that_is_off_here_does_not_hide_an_item_after_the_tests() {
    let off = if cfg!(windows) { "unix" } else { "windows" };
    let package = format!("{PACKAGE}[lints.rust]\nunexpected_cfgs = \"allow\"\n");
    let lib = |cfg: &str| format!("#[cfg(test)]\nmod t {{}}\n#[cfg_attr({cfg}, derive(Clone))]\npub struct S;\n");
    let want = &["warning items_after_test_module src/lib.rs:2"][..];
    for cfg in ["feature = \"extra\"", off] {
        for args in [&[][..], &["--check-cfg-off"]] {
            same_as_clippy(&[("Cargo.toml", &package), ("src/lib.rs", &lib(cfg))], args, want, false);
        }
    }
    for cfg in ["test", "debug_assertions"] {
        same_as_clippy(&[("Cargo.toml", &package), ("src/lib.rs", &lib(cfg))], &[], &[], false);
    }
}

/// Each side of a change has its own table: one that asks for the code that is off adds its findings, and what a change writes in such
/// code is no finding by default.
#[test]
fn a_change_has_the_findings_in_code_that_is_off_where_its_table_asks_for_them() {
    let d = Dir::new();
    d.write("Cargo.toml", DENY_UNWRAP);
    d.write("src/lib.rs", "#[cfg(any())]\npub fn g() {}\n");
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "base"]);
    d.write("src/lib.rs", &format!("#[cfg(any())]\n{UNWRAP}"));
    assert_eq!(d.nagz(&["--base", "main"]).status.code(), Some(0));
    assert_eq!(d.nagz(&["--base", "main", "--check-cfg-off"]).status.code(), Some(1));
    d.git(&["commit", "-q", "-a", "-m", "off"]);
    assert_eq!(d.nagz(&["--base", "HEAD", "--check-cfg-off"]).status.code(), Some(0));
    d.write("Cargo.toml", &format!("{DENY_UNWRAP}[package.metadata.nagz]\ncheck-cfg-off = true\n"));
    assert_eq!(d.nagz(&["--base", "HEAD"]).status.code(), Some(1));
}

/// What the third review found: a `cfg` on a feature or a target took a crate's level away when another crate had the file
/// without one.
#[test]
fn a_crate_that_loads_a_file_under_a_target_or_a_feature_keeps_its_level() {
    let deny = format!("{DENY_UNWRAP}{FEATURES}");
    let allow = "#![allow(clippy::unwrap_used)]\n";
    let test = format!("{allow}{LOAD}");
    let script = format!("{allow}#[path = \"src/m.rs\"]\nmod m;\nfn main() {{}}\n");
    let unwrap = &["error unwrap_used src/m.rs:1"][..];
    for cfg in ["unix", "feature = \"on\""] {
        let lib = format!("#[cfg({cfg})]\npub mod m;\n");
        for other in [("tests/t.rs", test.as_str()), ("build.rs", script.as_str())] {
            same_as_clippy(&[("Cargo.toml", &deny), ("src/lib.rs", &lib), other, ("src/m.rs", UNWRAP)], &[], unwrap, true);
        }
        let lib = format!("#![deny(clippy::unwrap_used)]\n{lib}");
        let main = ("src/main.rs", "mod m;\nfn main() {}\n");
        let manifest = format!("{PACKAGE}{FEATURES}");
        same_as_clippy(&[("Cargo.toml", &manifest), ("src/lib.rs", &lib), main, ("src/m.rs", UNWRAP)], &[], unwrap, true);
        // Only the library exports the function.
        let lib = format!("#[cfg({cfg})]\npub mod m;\n");
        let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", &lib), main, ("src/m.rs", "pub unsafe fn f() {}\n")];
        same_as_clippy(&files, &[], &["warning missing_safety_doc src/m.rs:1"], false);
        same_as_clippy(&files, &["-D", "warnings"], &["error missing_safety_doc src/m.rs:1"], true);
    }
}

#[test]
fn code_for_tests_or_a_feature_has_the_other_build_s_level_when_the_feature_is_on() {
    let lib = |cfg: &str| format!("#![cfg_attr(test, allow(clippy::unwrap_used))]\n#[cfg(any(test, {cfg}))]\npub mod m;\n");
    let unwrap = &["error unwrap_used src/m.rs:1"][..];
    let deny = format!("{DENY_UNWRAP}{FEATURES}");
    for (cfg, want) in [("feature = \"on\"", unwrap), ("unix", unwrap), ("feature = \"off\"", &[]), ("miri", &[])] {
        let files = [("Cargo.toml", deny.as_str()), ("src/lib.rs", &lib(cfg)), ("src/m.rs", UNWRAP)];
        same_as_clippy(&files, &[], want, !want.is_empty());
    }
    // A package that asks for its own feature in its tests, as many do.
    let asks = format!("{deny}[dev-dependencies]\na = {{ path = \".\", features = [\"off\"] }}\n");
    let files = [("Cargo.toml", asks.as_str()), ("src/lib.rs", &lib("feature = \"off\"")), ("src/m.rs", UNWRAP)];
    same_as_clippy(&files, &[], unwrap, true);
}

#[test]
fn base_sees_a_feature_that_another_package_turns_on() {
    let d = Dir::new();
    d.write("Cargo.toml", "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"3\"\n");
    d.write("a/Cargo.toml", &format!("{DENY_UNWRAP}{FEATURES}"));
    d.write("a/src/lib.rs", "#![cfg_attr(test, allow(clippy::unwrap_used))]\n#[cfg(any(test, feature = \"off\"))]\npub mod m;\n");
    d.write("a/src/m.rs", UNWRAP);
    let b = "[package]\nname = \"b\"\nedition = \"2024\"\n[dependencies]\n";
    d.write("b/Cargo.toml", &format!("{b}a = {{ path = \"../a\" }}\n"));
    d.write("b/src/lib.rs", "");
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "base"]);
    assert_eq!(d.nagz(&[]).status.code(), Some(0));
    d.write("b/Cargo.toml", &format!("{b}a = {{ path = \"../a\", features = [\"off\"] }}\n"));
    for args in [&[][..], &["--base", "main"]] {
        assert_eq!(d.nagz(args).status.code(), Some(1), "{args:?}");
    }
}

#[test]
fn a_target_whose_required_features_are_off_gives_no_level() {
    let test = format!("#![deny(clippy::unwrap_used)]\n{LOAD}");
    for (feature, want) in [("on", &["error unwrap_used src/m.rs:1"][..]), ("off", &[])] {
        let manifest = format!("{PACKAGE}{FEATURES}[[test]]\nname = \"t\"\nrequired-features = [\"{feature}\"]\n");
        let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", "pub mod m;\n"), ("tests/t.rs", &test), ("src/m.rs", UNWRAP)];
        same_as_clippy(&files, &[], want, !want.is_empty());
    }
}

/// #53 (5): a test that isn't built, a library without tests, and one file under a feature and without it, at two levels.
#[test]
fn code_that_no_build_of_its_only_crate_has_gives_no_finding() {
    let base = format!("{DENY_UNWRAP}{FEATURES}");
    let gated = format!("{base}[[test]]\nname = \"t\"\nrequired-features = [\"off\"]\n");
    let untested = format!("{base}[lib]\ntest = false\nbench = false\n");
    let one = |cfg: &str, level: &str| format!("#[cfg({cfg})]\n#[{level}(clippy::unwrap_used)]\n#[path = \"m.rs\"]\npub mod ");
    let twice = |on: &str, off: &str| format!("{}a;\n{}b;\n", one("feature = \"off\"", on), one("not(feature = \"off\")", off));
    same_as_clippy(&[("Cargo.toml", &gated), ("src/lib.rs", ""), ("tests/t.rs", UNWRAP)], &[], &[], false);
    same_as_clippy(&[("Cargo.toml", &untested), ("src/lib.rs", &format!("#[cfg(test)]\n{UNWRAP}"))], &[], &[], false);
    let files = |lib: &str| run(&[("Cargo.toml", &base), ("src/lib.rs", lib), ("src/m.rs", UNWRAP)], &[]).0;
    assert_eq!(files(&twice("deny", "allow")), [""; 0]);
    assert_eq!(files(&twice("allow", "deny")), ["error unwrap_used src/m.rs:1"]);
}

/// #53 (2): cargo asks whether the dependency has the feature in the run.
#[test]
fn a_target_that_needs_a_dependency_s_feature_is_built_when_the_dependency_has_it() {
    let test = format!("#![deny(clippy::unwrap_used)]\n{LOAD}");
    let b = "[package]\nname = \"b\"\nedition = \"2024\"\n[features]\nx = []\n";
    let optional = "[dependencies]\nb = { path = \"b\", features = [\"x\"], optional = true }\n[features]\ndefault = [\"y\"]\n";
    for (need, manifest, built) in [
        ("b/x", "[dependencies]\nb = { path = \"b\", features = [\"x\"] }\n", true),
        ("b/x", "[dependencies]\nb = { path = \"b\" }\n", false),
        ("b/x", "[dev-dependencies]\nb = { path = \"b\", features = [\"x\"] }\n", true),
        // It goes by the name that the package gives it.
        ("bb/x", "[dependencies]\nbb = { package = \"b\", path = \"b\", features = [\"x\"] }\n", true),
        ("b/x", "[dependencies]\nbb = { package = \"b\", path = \"b\", features = [\"x\"] }\n", false),
        ("b/x", &format!("{optional}y = []\n"), false),
        ("b/x", &format!("{optional}y = [\"dep:b\"]\n"), true),
        ("b/x", &format!("{optional}y = [\"b\"]\n"), true),
        ("b/x", &format!("{optional}y = [\"b/x\"]\n"), true),
        ("b/x", &format!("{optional}y = [\"b?/x\"]\n"), false),
        // A feature with the dependency's name that doesn't turn it on.
        ("b/x", &format!("{optional}y = [\"b\"]\nb = []\nz = [\"dep:b\"]\n"), false),
    ] {
        let manifest =
            format!("{PACKAGE}{manifest}[[test]]\nname = \"t\"\nrequired-features = [\"{need}\"]\n[workspace]\nmembers = [\"b\"]\n");
        let files = [
            ("Cargo.toml", manifest.as_str()),
            ("src/lib.rs", "pub mod m;\n"),
            ("tests/t.rs", &test),
            ("src/m.rs", UNWRAP),
            ("b/Cargo.toml", b),
            ("b/src/lib.rs", ""),
        ];
        let want = if built { &["error unwrap_used src/m.rs:1"][..] } else { &[] };
        same_as_clippy(&files, &[], want, built);
    }
}

/// #53 (1): what sets the name is a build script, whose output nagz doesn't see, cargo's configuration, or rustc.
#[test]
fn code_for_tests_or_a_name_that_something_sets_has_the_other_build_s_level() {
    let deny = format!("{DENY_UNWRAP}[lints.rust]\nunexpected_cfgs = \"allow\"\n");
    let lib = |cfg: &str| format!("#![cfg_attr(test, allow(clippy::unwrap_used))]\n#[cfg(any(test, {cfg}))]\nmod m;\n");
    let unwrap = &["error unwrap_used src/m.rs:1"][..];
    let script = "fn main() { println!(\"cargo::rustc-check-cfg=cfg(has_x)\"); println!(\"cargo::rustc-cfg=has_x\"); }\n";
    let files = [("Cargo.toml", deny.as_str()), ("build.rs", script), ("src/lib.rs", &lib("has_x")), ("src/m.rs", UNWRAP)];
    same_as_clippy(&files, &[], unwrap, true);
    let config = "[build]\nrustflags = [\"--cfg\", \"tokio_unstable\"]\n";
    let lib_of = lib("tokio_unstable");
    let files = [("Cargo.toml", deny.as_str()), (".cargo/config.toml", config), ("src/lib.rs", &lib_of), ("src/m.rs", UNWRAP)];
    same_as_clippy(&files, &[], unwrap, true);
    let manifest = format!("{DENY_UNWRAP}[lib]\nproc-macro = true\n");
    let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", &lib("proc_macro")), ("src/m.rs", UNWRAP)];
    same_as_clippy(&files, &[], unwrap, true);
}

/// Review of #119: where nothing sets the name, or only a tool that isn't clippy does, clippy has nothing.
#[test]
fn a_name_that_nothing_sets_gives_no_finding() {
    let lib = |cfg: &str| {
        format!("#![allow(unexpected_cfgs)]\n#![cfg_attr(test, allow(clippy::unwrap_used))]\n#[cfg(any(test, {cfg}))]\n{UNWRAP}")
    };
    let nothing = "fn main() {}\n";
    let tools = ["coverage", "coverage_nightly", "fuzzing", "rust_analyzer", "shuttle", "tarpaulin"];
    for name in ["has_x", "nightly", "bench", "proc_macro"].into_iter().chain(tools) {
        same_as_clippy(&[("Cargo.toml", DENY_UNWRAP), ("src/lib.rs", &lib(name))], &[], &[], false);
    }
    for name in tools {
        same_as_clippy(&[("Cargo.toml", DENY_UNWRAP), ("build.rs", nothing), ("src/lib.rs", &lib(name))], &[], &[], false);
    }
    // A configuration that sets another name.
    let config = "[build]\nrustflags = [\"--cfg\", \"has_y\"]\n[alias]\nc = \"check\"\n";
    same_as_clippy(&[("Cargo.toml", DENY_UNWRAP), (".cargo/config.toml", config), ("src/lib.rs", &lib("has_x"))], &[], &[], false);
    let after = "#![allow(unexpected_cfgs)]\n#[cfg(test)]\nmod tests {}\n#[cfg(any(not(test), has_x))]\npub fn b() {}\n";
    same_as_clippy(&[("Cargo.toml", PACKAGE), ("src/lib.rs", after)], &[], &[], false);
    let script = "fn main() { println!(\"cargo::rustc-check-cfg=cfg(has_x)\"); println!(\"cargo::rustc-cfg=has_x\"); }\n";
    let want = &["warning items_after_test_module src/lib.rs:3"];
    same_as_clippy(&[("Cargo.toml", PACKAGE), ("build.rs", script), ("src/lib.rs", after)], &[], want, false);
}

/// Review of #119: cargo reads its configuration above the root too, and a change to what sets a name reaches the package.
#[test]
fn what_sets_a_name_is_seen_above_the_root_and_in_a_change() {
    let lib = "#![cfg_attr(test, allow(clippy::unwrap_used))]\n#[cfg(any(test, has_x))]\nmod m;\n";
    let config = "[build]\nrustflags = [\"--cfg\", \"has_x\"]\n";
    let d = Dir::new();
    d.write("p/Cargo.toml", DENY_UNWRAP);
    d.write("p/src/lib.rs", lib);
    d.write("p/src/m.rs", UNWRAP);
    let run = || Command::new(env!("CARGO_BIN_EXE_nagz")).args(EVERY).arg(d.0.join("p")).output().expect("nagz runs").status.code();
    assert_eq!(run(), Some(0));
    d.write(".cargo/config.toml", config);
    assert_eq!(run(), Some(1));
    for (path, text) in [(".cargo/config.toml", config), ("build.rs", "fn main() {}\n")] {
        let d = Dir::new();
        d.write("Cargo.toml", DENY_UNWRAP);
        d.write("src/lib.rs", lib);
        d.write("src/m.rs", UNWRAP);
        d.git(&["init", "-q", "-b", "main"]);
        d.git(&["add", "-A"]);
        d.git(&["commit", "-q", "-m", "base"]);
        assert_eq!(d.nagz(&["--base", "main"]).status.code(), Some(0));
        d.write(path, text);
        for args in [&[][..], &["--base", "main"]] {
            assert_eq!(d.nagz(args).status.code(), Some(1), "{path} {args:?}");
        }
    }
}

/// #53 (1): `std` is off in the workspace, though the fuzz targets beside it ask for it.
#[test]
fn a_workspace_beside_this_one_turns_no_feature_on() {
    let lib = "#![cfg_attr(test, allow(clippy::unwrap_used))]\n#[cfg(any(test, not(feature = \"std\")))]\npub mod m;\n";
    let fuzz = "[package]\nname = \"fuzz\"\nedition = \"2024\"\n[dependencies]\na = { path = \"..\", features = [\"std\"] }\n";
    let excludes = "[workspace]\nexclude = [\"fuzz\"]\n";
    for (of_root, of_fuzz) in [(excludes, ""), ("", "[workspace]\n")] {
        let manifest = format!("{DENY_UNWRAP}[features]\nstd = []\n{of_root}");
        let files = [
            ("Cargo.toml", manifest.as_str()),
            ("src/lib.rs", lib),
            ("src/m.rs", UNWRAP),
            ("fuzz/Cargo.toml", &format!("{fuzz}{of_fuzz}")),
            ("fuzz/src/lib.rs", ""),
        ];
        same_as_clippy(&files, &[], &["error unwrap_used src/m.rs:1"], true);
    }
}

/// #53 (3): rustc refuses this crate, but nagz follows no `include!`, so all it can say is what it saw.
#[test]
fn a_file_that_is_not_utf_8_is_not_said_to_be_in_no_crate() {
    let d = Dir::new();
    d.write("Cargo.toml", PACKAGE);
    d.write("src/lib.rs", "include!(\"parts/x.rs\");\n");
    d.write("src/parts/x.rs", "");
    std::fs::write(d.0.join("src/parts/x.rs"), b"// \xe9\n").expect("a file");
    let stderr = String::from_utf8_lossy(&d.nagz(&[]).stderr).to_string();
    assert!(stderr.contains("note: src/parts/x.rs wasn't checked") && stderr.contains("no crate is seen to use it"), "{stderr}");
}

#[test]
fn only_attributes_that_set_a_level_make_a_way_of_their_own() {
    let mut files = vec![("Cargo.toml".to_string(), PACKAGE.to_string()), ("tests/common/mod.rs".to_string(), UNWRAP.to_string())];
    files.extend((0..70).map(|i| (format!("tests/t{i:03}.rs"), format!("#![allow(unused_{i})]\nmod common;\n"))));
    files.push(("tests/zz.rs".to_string(), "#![deny(clippy::unwrap_used)]\nmod common;\n".to_string()));
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
    same_as_clippy(&files, &[], &["error unwrap_used tests/common/mod.rs:1"], true);
}

#[test]
fn a_file_with_more_ways_than_are_followed_is_an_error() {
    let mut files = vec![("Cargo.toml".to_string(), PACKAGE.to_string()), ("tests/common/mod.rs".to_string(), UNWRAP.to_string())];
    let lints = nagz::Lint::ALL;
    let two = lints.iter().flat_map(|a| lints.iter().map(move |b| (a.name(), b.name()))).take(260).enumerate();
    files.extend(two.map(|(i, (a, b))| (format!("tests/t{i:03}.rs"), format!("#![allow({a})]\n#![warn({b})]\nmod common;\n"))));
    files.push(("tests/zz.rs".to_string(), "#![deny(clippy::unwrap_used)]\nmod common;\n".to_string()));
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
    let (_, code, errors) = run(&files, &[]);
    assert_eq!((code, errors.len()), (Some(4), 1), "{errors:?}");
    assert!(errors[0].starts_with("tests/common/mod.rs wasn't checked: not in every way"), "{errors:?}");
}

#[test]
fn a_file_below_more_modules_than_are_followed_is_an_error() {
    let mut files = vec![("Cargo.toml".to_string(), PACKAGE.to_string())];
    files.push(("src/lib.rs".to_string(), "#[deny(clippy::needless_bool)]\npub mod m;\n".to_string()));
    files.extend((1..70).map(|i| (format!("src/{}.rs", vec!["m"; i].join("/")), "pub mod m;\n".to_string())));
    files.push((format!("src/{}.rs", ["m"; 70].join("/")), BOOL.to_string()));
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
    let (_, code, errors) = run(&files, &[]);
    assert_eq!((code, errors.len()), (Some(4), 1), "{errors:?}");
}

#[test]
fn a_single_import_has_the_levels_of_the_crates_where_no_module_is_pub() {
    let m = "use core;\npub fn h() { let _ = core::mem::size_of::<u8>(); }\n";
    let main = "mod m;\nfn main() { m::h() }\n";
    let files = [("Cargo.toml", PACKAGE), ("src/lib.rs", "#![deny(clippy::all)]\npub mod m;\n"), ("src/main.rs", main), ("src/m.rs", m)];
    same_as_clippy(&files, &[], &["warning single_component_path_imports src/m.rs:1"], false);
    let allowed = format!("#![allow(clippy::all)]\n{main}");
    let files = [("Cargo.toml", PACKAGE), ("src/lib.rs", "pub mod m;\n"), ("src/main.rs", allowed.as_str()), ("src/m.rs", m)];
    same_as_clippy(&files, &["-D", "warnings"], &[], false);
}

#[test]
fn the_old_name_of_disallowed_names_gives_its_list() {
    let lib = "pub fn f() {\n    let foo = 1;\n    let bar = 2;\n    let _ = (foo, bar);\n}\n";
    for (toml, want) in
        [("blacklisted-names = [\"bar\"]\n", &["warning disallowed_names src/lib.rs:3"][..]), ("blacklisted-names = []\n", &[])]
    {
        same_as_clippy(&[("Cargo.toml", PACKAGE), ("clippy.toml", toml), ("src/lib.rs", lib)], &[], want, false);
    }
}

#[test]
fn a_file_of_another_package_has_the_levels_of_the_one_that_loads_it() {
    const ROOT: &str = "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"3\"\n";
    let b = PACKAGE.replace("\"a\"", "\"b\"");
    let b_denies = DENY_UNWRAP.replace("\"a\"", "\"b\"");
    let load = "#[path = \"../../a/src/m.rs\"]\npub mod m;\n";
    let tree = |a: &'static str, b: &str, lib: &'static str| {
        let files = [("Cargo.toml", ROOT), ("a/Cargo.toml", a), ("a/src/lib.rs", lib), ("a/src/m.rs", UNWRAP)];
        let files = files.map(|(p, t)| (p, t.to_string()));
        files.into_iter().chain([("b/Cargo.toml", b.to_string()), ("b/src/lib.rs", load.to_string())]).collect::<Vec<_>>()
    };
    for (files, want) in [
        // Its own package denies the lint and allows it in the crate; the other has it at `allow`.
        (tree(DENY_UNWRAP, &b, "#![allow(clippy::unwrap_used)]\npub mod m;\n"), &[][..]),
        (tree(DENY_UNWRAP, &b, ""), &[]),
        (tree(PACKAGE, &b_denies, "pub mod m;\n"), &["error unwrap_used a/src/m.rs:1"]),
    ] {
        let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
        same_as_clippy(&files, &[], want, !want.is_empty());
    }
}

#[test]
fn base_follows_a_level_through_the_path_of_a_second_file() {
    let d = Dir::new();
    d.write("Cargo.toml", PACKAGE);
    d.write("src/lib.rs", "");
    d.write("src/m.rs", UNWRAP);
    d.write("tests/a.rs", "mod common;\n");
    d.write("tests/common/mod.rs", "#[path = \"../../src/m.rs\"]\nmod m;\n");
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "base"]);
    d.write("tests/a.rs", "#![deny(clippy::unwrap_used)]\nmod common;\n");
    for args in [&[][..], &["--base", "main"]] {
        let out = d.nagz(args);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(out.status.code(), Some(1), "{args:?} {stdout}");
        assert!(stdout.contains("--> src/m.rs:1:"), "{args:?} {stdout}");
    }
}

#[test]
fn a_macro_with_a_name_of_std_s_silences_that_name_in_its_package() {
    let manifest = format!("{PACKAGE}[lints.clippy]\ndbg_macro = \"deny\"\ntodo = \"deny\"\n");
    let files = [
        ("Cargo.toml", manifest.as_str()),
        ("src/lib.rs", "macro_rules! dbg { ($e:expr) => { $e } }\npub mod m;\n"),
        ("src/m.rs", "pub fn f() -> u8 { dbg!(1) }\npub fn g() -> u8 { std::dbg!(1) }\npub fn h() { todo!() }\n"),
    ];
    same_as_clippy(&files, &[], &["error dbg_macro src/m.rs:2", "error todo src/m.rs:3"], true);
    // One that can't leave its file silences nothing in another, unless a `#[macro_use]` hands it on.
    let user = "macro_rules! dbg { ($e:expr) => { $e } }\npub fn f() -> u8 { dbg!(1) }\n";
    let call = "pub fn g() -> u8 { dbg!(1) }\n";
    for (lib, want) in [("mod own;\npub mod m;\n", &["error dbg_macro src/m.rs:1"][..]), ("#[macro_use]\nmod own;\npub mod m;\n", &[])] {
        let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", lib), ("src/own.rs", user), ("src/m.rs", call)];
        same_as_clippy(&files, &[], want, !want.is_empty());
    }
    // Nor does one with a path: where it is called, a `use` has its name.
    let user = format!("{user}pub(crate) use dbg;\n");
    let lib = ("src/lib.rs", "mod own;\npub mod m;\n");
    let files = [("Cargo.toml", manifest.as_str()), lib, ("src/own.rs", user.as_str()), ("src/m.rs", call)];
    same_as_clippy(&files, &[], &["error dbg_macro src/m.rs:1"], true);
}

#[test]
fn a_crate_s_macro_silences_that_name_in_no_other_crate_unless_the_library_exports_it() {
    let manifest = format!("{PACKAGE}[lints.clippy]\ndbg_macro = \"deny\"\n");
    let own = "macro_rules! dbg { ($($e:tt)*) => { () } }\n";
    let call = "pub fn f() { dbg!(1); }\n";
    let example = format!("#[macro_export]\n{own}fn main() {{ dbg!(2); }}\n");
    let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", call), ("examples/e.rs", &example)];
    same_as_clippy(&files, &[], &["error dbg_macro src/lib.rs:1"], true);
    // A file that both have: in the library the call is of std's.
    let example = format!("{own}#[path = \"../src/m.rs\"]\nmod m;\nfn main() {{}}\n");
    let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", "pub mod m;\n"), ("examples/e.rs", &example), ("src/m.rs", call)];
    same_as_clippy(&files, &[], &["error dbg_macro src/m.rs:1"], true);
    let test = "#[macro_use]\nextern crate a;\n#[test]\nfn t() { dbg!(1); }\n";
    let lib = format!("#[macro_export]\n{own}");
    same_as_clippy(&[("Cargo.toml", &manifest), ("src/lib.rs", &lib), ("tests/t.rs", test)], &[], &[], false);
    let lib = format!("{own}mod m;\n");
    let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", &lib), ("src/m.rs", call), ("tests/t.rs", call)];
    same_as_clippy(&files, &[], &["error dbg_macro tests/t.rs:1"], true);
}

#[test]
fn a_file_loaded_by_its_name_and_by_a_path_has_the_files_of_both() {
    let files = [
        ("Cargo.toml", PACKAGE),
        ("src/main.rs", "#![deny(clippy::unwrap_used)]\nmod n;\n#[path = \"n.rs\"]\nmod x;\nfn main() {}\n"),
        ("src/n.rs", "mod k;\n"),
        ("src/n/k.rs", ""),
        ("src/k.rs", UNWRAP),
    ];
    same_as_clippy(&files, &[], &["error unwrap_used src/k.rs:1", "warning duplicate_mod src/main.rs:2"], true);
}

#[test]
fn an_example_that_is_tested_is_built_both_ways() {
    let manifest = format!("{PACKAGE}[[example]]\nname = \"e\"\ntest = true\n");
    let example = format!("#![cfg_attr(test, deny(clippy::needless_bool))]\n{BOOL}fn main() {{}}\n");
    let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", ""), ("examples/e.rs", example.as_str())];
    same_as_clippy(&files, &[], &["error needless_bool examples/e.rs:2", "warning needless_bool examples/e.rs:2"], true);
}

#[test]
fn a_module_named_tests_is_test_code_only_under_cfg_test() {
    let toml = ("clippy.toml", "allow-unwrap-in-tests = true\n");
    let files = [("Cargo.toml", DENY_UNWRAP), toml, ("src/lib.rs", "pub mod tests;\n"), ("src/tests.rs", UNWRAP)];
    same_as_clippy(&files, &[], &["error unwrap_used src/tests.rs:1"], true);
    let files = [("Cargo.toml", DENY_UNWRAP), toml, ("src/lib.rs", "#[cfg(test)]\nmod tests;\n"), ("src/tests.rs", UNWRAP)];
    same_as_clippy(&files, &[], &[], false);
}

/// As clippy 1.100.1 finds them (2026-12-26): a `#[cfg(test)]` on the `mod` that loads a file is around the tests in it, and one with more in
/// the `cfg` isn't, nor is the `tests` directory. An assertion needs no message in the first and the last.
#[test]
fn a_test_is_in_a_test_module_by_the_mod_that_loads_its_file() {
    let manifest = format!("{PACKAGE}[lints.clippy]\ntests_outside_test_module = \"deny\"\nmissing_assert_message = \"deny\"\n");
    let test = "#[test]\nfn a() {\n    b(1);\n}\nfn b(c: u8) {\n    assert!(c == 1);\n}\n";
    let lib =
        "#[cfg(test)]\nmod inside;\n#[cfg(all(test, not(any())))]\nmod outside;\nmod own;\n#[cfg(test)]\nmod above {\n    mod below;\n}\n";
    let own = format!("#![cfg(test)]\n{test}");
    let files = [
        ("Cargo.toml", manifest.as_str()),
        ("src/lib.rs", lib),
        ("src/inside.rs", test),
        ("src/outside.rs", test),
        ("src/own.rs", &own),
        ("src/above/below.rs", test),
        ("tests/of_the_package.rs", test),
    ];
    let want = [
        "error missing_assert_message src/outside.rs:6",
        "error tests_outside_test_module src/outside.rs:2",
        "error tests_outside_test_module tests/of_the_package.rs:2",
    ];
    same_as_clippy(&files, &[], &want, true);
}

const LINTS: &str = "[lints.clippy]\nunwrap_used = \"deny\"\ndbg_macro = \"deny\"\nprint_stdout = \"deny\"\n";
const ALLOW_IN_TESTS: &str = "allow-unwrap-in-tests = true\nallow-dbg-in-tests = true\nallow-print-in-tests = true\n";
const HELPER: &str = "fn helper(o: Option<u8>) -> u8 {\n    println!(\"x\");\n    dbg!(1);\n    o.unwrap()\n}\n";

/// As clippy 1.100.1 finds them (2026-12-21): a `#[cfg(test)]` module that a `cfg_attr` gives a path is test code, in either
/// order of the two attributes, and one whose `cfg_attr` never holds is not built at all.
#[test]
fn a_cfg_test_module_with_a_cfg_attr_path_is_test_code() {
    let manifest = format!("{PACKAGE}{LINTS}[lints.rust]\ndead_code = \"allow\"\n");
    for lib in [
        "#[cfg(test)]\n#[cfg_attr(unix, path = \"t.rs\")]\nmod tests;\n",
        "#[cfg_attr(unix, path = \"t.rs\")]\n#[cfg(test)]\nmod tests;\n",
        "#[cfg_attr(test, path = \"t.rs\")]\n#[cfg(test)]\nmod tests;\n",
        "#[cfg(test)]\n#[cfg_attr(any(), path = \"t.rs\")]\nmod tests;\n",
    ] {
        let files = [
            ("Cargo.toml", manifest.as_str()),
            ("clippy.toml", ALLOW_IN_TESTS),
            ("src/lib.rs", lib),
            ("src/t.rs", HELPER),
            ("src/tests.rs", ""),
        ];
        same_as_clippy(&files, &[], &[], false);
    }
}

#[test]
fn a_module_with_a_cfg_attr_path_and_no_cfg_test_is_not_test_code() {
    let manifest = format!("{PACKAGE}{LINTS}[lints.rust]\ndead_code = \"allow\"\n");
    let lib = "#[cfg_attr(unix, path = \"t.rs\")]\nmod tests;\n";
    let files = [("Cargo.toml", manifest.as_str()), ("clippy.toml", ALLOW_IN_TESTS), ("src/lib.rs", lib), ("src/t.rs", HELPER)];
    let want = ["error dbg_macro src/t.rs:3", "error print_stdout src/t.rs:2", "error unwrap_used src/t.rs:4"];
    same_as_clippy(&files, &[], &want, true);
}

#[test]
fn the_root_s_own_path_makes_no_file_test_code() {
    let d = Dir::new();
    for (path, text) in [("Cargo.toml", DENY_UNWRAP), ("clippy.toml", "allow-unwrap-in-tests = true\n"), ("src/loose.rs", UNWRAP)] {
        d.write(&format!("tests/p/{path}"), text);
    }
    let out = Command::new(env!("CARGO_BIN_EXE_nagz")).args(EVERY).arg(d.0.join("tests/p")).output().expect("nagz runs");
    assert_eq!(out.status.code(), Some(1), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn a_root_with_nothing_to_check_is_a_bad_argument() {
    let d = Dir::new();
    d.write("Cargo.toml", PACKAGE);
    for root in ["", "no-such-directory", "Cargo.toml"] {
        let out = Command::new(env!("CARGO_BIN_EXE_nagz")).args(EVERY).arg(d.0.join(root)).output().expect("nagz runs");
        assert_eq!(out.status.code(), Some(2), "{root:?} {}", String::from_utf8_lossy(&out.stderr));
    }
}

#[test]
fn a_file_that_is_not_utf_8_is_an_error() {
    let d = repo();
    std::fs::write(d.0.join("src/new.rs"), b"pub fn q() {} // \xff\n").expect("a file");
    for args in [&[][..], &["--base", "main"]] {
        let out = d.nagz(args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(4), "{args:?} {stderr}");
        assert!(stderr.contains("error: src/new.rs wasn't checked: it can't be read as UTF-8 text"), "{args:?} {stderr}");
    }
}

/// Clippy doesn't read it either.
#[test]
fn a_file_that_is_not_utf_8_and_that_no_crate_loads_is_only_named() {
    let d = repo();
    d.write("tests/data/latin.rs", "");
    std::fs::write(d.0.join("tests/data/latin.rs"), b"// \xe9\n").expect("a file");
    for args in [&[][..], &["--base", "main"]] {
        let out = d.nagz(args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{args:?} {stderr}");
        assert!(stderr.contains("note: tests/data/latin.rs wasn't checked"), "{args:?} {stderr}");
    }
}

#[cfg(unix)]
#[test]
fn a_directory_that_cannot_be_listed_is_an_error_only_where_a_crate_may_have_files() {
    use std::os::unix::fs::PermissionsExt;
    for (dir, lib, code) in [
        ("data/db", "", 0),
        ("src/gone", "", 0),
        ("src/gone", "#[path = \"gone/x.rs\"]\nmod x;\n", 4),
        ("tests", "", 4),
        ("crates/c", "", 4),
        // A path dependency of the root and one of a member.
        ("dep", "", 4),
        ("far/dep", "", 4),
    ] {
        let d = Dir::new();
        let depends = |on: &str, of: &str| if dir == of { format!("[dependencies]\nx = {{ path = \"{on}\" }}\n") } else { String::new() };
        let root = if dir == "far/dep" { depends("m", "far/dep") } else { depends("dep", "dep") };
        d.write("Cargo.toml", &format!("{PACKAGE}[workspace]\nmembers = [\"crates/*\"]\n{root}"));
        d.write("m/Cargo.toml", &format!("{}{}", PACKAGE.replace("\"a\"", "\"m\""), depends("../far/dep", "far/dep")));
        d.write("src/lib.rs", lib);
        d.write(&format!("{dir}/x.rs"), "");
        let path = d.0.join(dir);
        let mode = |mode| std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("a directory of ours");
        mode(0o000);
        let listed = std::fs::read_dir(&path).is_ok();
        let out = d.nagz(&[]);
        mode(0o755);
        let stderr = String::from_utf8_lossy(&out.stderr);
        // Root lists every directory.
        if !listed {
            assert_eq!(out.status.code(), Some(code), "{dir} {lib} {stderr}");
            assert!(stderr.contains(&format!("{dir} wasn't checked")), "{dir} {stderr}");
        }
    }
}

#[test]
fn a_lint_group_with_the_priority_of_a_lint_is_a_finding_in_the_manifest() {
    let d = Dir::new();
    d.write("Cargo.toml", "[package]\nname = \"a\"\n[lints.clippy]\npedantic = \"warn\"\ntodo = \"allow\"\n");
    d.write("src/lib.rs", "pub fn f() {}\n");
    let out = d.nagz(&[]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("lint group `pedantic` has the same priority (0) as a lint"), "{stdout}");
    assert!(stdout.contains("--> Cargo.toml:4:1"), "{stdout}");
    assert!(stdout.starts_with("error:"), "a correctness lint is deny: {stdout}");
    assert_eq!(out.status.code(), Some(1));
    d.write("Cargo.toml", "[package]\nname = \"a\"\n[lints.clippy]\npedantic = { level = \"warn\", priority = -1 }\ntodo = \"allow\"\n");
    assert_eq!(d.nagz(&[]).status.code(), Some(0));
    d.write(
        "Cargo.toml",
        "[package]\nname = \"a\"\n[lints.clippy]\npedantic = \"warn\"\ntodo = \"allow\"\nlint_groups_priority = \"allow\"\n",
    );
    assert_eq!(d.nagz(&[]).status.code(), Some(0));
}

#[test]
fn restriction_in_the_manifest_is_a_finding_of_each_crate_at_the_top_of_its_root() {
    let d = Dir::new();
    d.write("Cargo.toml", "[package]\nname = \"a\"\n[lints.clippy]\nrestriction = { level = \"warn\", priority = -1 }\n");
    d.write("src/lib.rs", "pub fn f() {}\n");
    d.write("src/main.rs", "fn main() {}\n");
    let stdout = String::from_utf8_lossy(&d.nagz(&[]).stdout).to_string();
    assert!(stdout.contains("--> src/lib.rs:1:1") && stdout.contains("--> src/main.rs:1:1"), "{stdout}");
    assert_eq!(stdout.matches("`clippy::restriction` is not meant to be enabled as a group").count(), 2, "{stdout}");
    d.write(
        "Cargo.toml",
        "[package]\nname = \"a\"\n[lints.clippy]\nrestriction = { level = \"warn\", priority = -1 }\nblanket_clippy_restriction_lints = \"allow\"\n",
    );
    assert_eq!(d.nagz(&[]).status.code(), Some(0));
    d.write("src/lib.rs", "#![allow(clippy::blanket_clippy_restriction_lints, reason = \"each crate says it once\")]\n");
    d.write("Cargo.toml", "[package]\nname = \"a\"\n[lints.clippy]\nrestriction = { level = \"warn\", priority = -1 }\n");
    let stdout = String::from_utf8_lossy(&d.nagz(&[]).stdout).to_string();
    assert!(!stdout.contains("src/lib.rs"), "{stdout}");
}

/// Runs nagz in `dir` with these arguments and no others.
fn nagz_in(dir: &Dir, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nagz")).args(every(args)).args(args).current_dir(&dir.0).output().expect("nagz runs")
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
    for args in [&["-D", "warnings"][..], &["-D", "warnings", "."], &["--deny=warnings", "."]] {
        assert_eq!(nagz_in(&d, args).status.code(), Some(1), "{args:?}");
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
        &[".", "--cache-max-age", "3"],
        &[".", "--cache-max-size", "3"],
        &[".", "--cache", "c", "--cache-max-age", "-1"],
        &[".", "--cache", "c", "--cache-max-size", "64M"],
        &[".", "--base"],
        &[".", "--base", "--cache", "c"],
        &[".", "--force-warn"],
        &[".", "--force-warn", "clippy::no_such_lint"],
        &[".", "-D"],
        &["-D", "."],
        &["-D", "--base", "main"],
        &["-D", "clippy::no_such_lint"],
        &["-Wclippy::no_such_lint"],
        &["--deny=clippy::todo"],
        &["--document-private-items"],
        &["--package"],
        &["--package", "no-such-package"],
        &["--package", "a", "--base", "main"],
        &["no-such-directory", "--doc-links"],
        &["--doc-links", "no-such-directory"],
        &["--doc-links", "--package"],
        &["--doc-links", "--package", "--document-private-items"],
        &["--doc-links", "-D"],
        &["--doc-links", "-D", "rustdoc::broken_intra_doc_links"],
        &["--doc-links", "--base", "main"],
        &["--doc-links", "-D", "warnings", "--base", "main"],
        &["--doc-links", "--cache", "c"],
        &["--doc-links", "--force-warn", "clippy::todo"],
        &["--doc-links", "-W", "clippy::todo"],
        &["--doc-links", "-Aclippy::todo"],
        &["--doc-links", "-D", "clippy::todo"],
        &["--doc-links", "-F", "clippy::pedantic"],
        &["--doc-links", "-W", "warnings"],
        &["--doc-links", "-D", "warnings", "-A", "warnings"],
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
    for args in [&["--doc-links"][..], &["--doc-links", "-D", "warnings"], &["--doc-links", "--package", "a"]] {
        let out = dir.nagz(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("--features types"), "{args:?}");
    }
}

/// Clippy 1.100.1 takes a lint's old name in `--force-warn` and in the levels (2026-12-23).
#[test]
fn a_flag_takes_a_lint_s_old_name() {
    let d = Dir::new();
    d.write("Cargo.toml", MANIFEST);
    d.write("src/lib.rs", "#[allow(clippy::unwrap_used)]\npub fn f(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n");
    for (args, code, found) in [
        (&["--force-warn", "clippy::option_unwrap_used"][..], 0, 1),
        (&["-D", "clippy::option_unwrap_used"], 0, 0),
        (&["-F", "clippy::result_unwrap_used"], 1, 1),
    ] {
        let out = d.nagz(args);
        let text = String::from_utf8_lossy(&out.stdout).matches("= note: `clippy::unwrap_used`").count();
        assert_eq!((out.status.code(), text), (Some(code), found), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }
    assert_eq!(d.nagz(&["--force-warn", "clippy::option_unwrap_usedd"]).status.code(), Some(2));
    // In `RUSTFLAGS` too, also where a cap leaves nothing else.
    for (flags, code, level) in [
        ("--force-warn clippy::option_unwrap_used", 0, "warning"),
        ("--force-warn clippy::option_unwrap_used --cap-lints allow", 0, "warning"),
        ("-F clippy::option_unwrap_used", 1, "error"),
    ] {
        let (got, found, err) = under(&d, &[("RUSTFLAGS", flags)], &JSON);
        assert_eq!((got, found), (Some(code), vec![format!("src/lib.rs:3: {level}: clippy::unwrap_used")]), "{flags}: {err}");
    }
}

#[test]
fn doc_link_options_need_doc_links() {
    let dir = Dir::new();
    let other_checks = ["--doc-links", "--force-warn", "clippy::todo"];
    for args in [&["--document-private-items"][..], &["--package", "x"], &["--package"], &other_checks] {
        assert_eq!(dir.nagz(args).status.code(), Some(2), "{args:?}");
    }
}

/// The lines (as `line:column`) that a run prints, in order.
fn places(out: &Output) -> Vec<String> {
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines().filter_map(|l| l.trim().strip_prefix("--> ")).map(String::from).collect()
}

#[test]
fn the_rust_version_and_the_edition_of_a_package_decide_what_a_lint_may_suggest() {
    let code = "pub fn f() -> f64 { 6.283 }\npub fn g() -> *const u8 { b\"a\\0\".as_ptr() }\n";
    let manifest = |extra: &str| {
        format!(
            "[package]\nname = \"a\"\nversion = \"0.1.0\"\n{extra}\n[lints.clippy]\nmanual_c_str_literals = \"warn\"\napprox_constant = \"warn\"\n"
        )
    };
    // `TAU` is 1.47's and `c".."` is 1.77's, in edition 2021.
    for (extra, clippy_toml, want) in [
        ("edition = \"2021\"", None, 2),
        ("edition = \"2021\"\nrust-version = \"1.46\"", None, 0),
        ("edition = \"2021\"\nrust-version = \"1.47\"", None, 1),
        ("edition = \"2021\"\nrust-version = \"1.46\"", Some("msrv = \"1.80\"\n"), 2),
        ("edition = \"2021\"\nrust-version = \"1.80\"", Some("msrv = \"1.46\"\n"), 0),
        ("edition = \"2018\"", None, 1),
        ("", None, 1),
    ] {
        let d = Dir::new();
        d.write("Cargo.toml", &manifest(extra));
        d.write("src/lib.rs", code);
        if let Some(toml) = clippy_toml {
            d.write("clippy.toml", toml);
        }
        let out = d.nagz(&[]);
        assert_eq!(places(&out).len(), want, "{extra:?} {clippy_toml:?}: {}", String::from_utf8_lossy(&out.stdout));
    }
}

#[test]
fn a_member_takes_the_edition_and_the_rust_version_of_the_workspace() {
    let d = Dir::new();
    d.write("Cargo.toml", "[workspace]\nmembers = [\"m\"]\n[workspace.package]\nedition = \"2021\"\nrust-version = \"1.70\"\n");
    d.write(
        "m/Cargo.toml",
        "[package]\nname = \"m\"\nversion = \"0.1.0\"\nedition.workspace = true\nrust-version.workspace = true\n[lints.clippy]\nmanual_c_str_literals = \"warn\"\n",
    );
    d.write("m/src/lib.rs", "pub fn g() -> *const u8 { b\"a\\0\".as_ptr() }\n");
    assert_eq!(places(&d.nagz(&[])).len(), 0);
    d.write("Cargo.toml", "[workspace]\nmembers = [\"m\"]\n[workspace.package]\nedition = \"2021\"\nrust-version = \"1.80\"\n");
    assert_eq!(places(&d.nagz(&[])).len(), 1);
}

#[test]
fn allow_print_in_tests_silences_the_print_lints_in_tests_and_not_the_write_lints() {
    let code = "pub fn f(o: &mut String) { println!(\"\"); let _ = writeln!(o, \"\"); }\n#[test]\nfn t(o: &mut String) { println!(\"\"); let _ = writeln!(o, \"\"); }\n";
    for (toml, want) in [("", 4), ("allow-print-in-tests = true\n", 3)] {
        let d = Dir::new();
        d.write("Cargo.toml", "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
        d.write("src/lib.rs", code);
        d.write("clippy.toml", toml);
        assert_eq!(places(&d.nagz(&[])).len(), want, "{toml:?}");
    }
}

#[test]
fn a_no_std_crate_says_core() {
    let code = "pub fn f() { let _ = std::iter::Empty::<u8>::default(); }\n";
    for (root, message) in [("", "`std::iter::empty()`"), ("#![no_std]\n", "`core::iter::empty()`")] {
        let d = Dir::new();
        d.write("Cargo.toml", "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
        d.write("src/lib.rs", &format!("{root}{code}"));
        let out = d.nagz(&[]);
        assert!(String::from_utf8_lossy(&out.stdout).contains(message), "{}", String::from_utf8_lossy(&out.stdout));
    }
}

#[test]
fn nothing_on_the_command_line_lowers_a_forbid() {
    // clippy 1.100.1 (2026-12-20): `-F` of a group, then `-A` or `-W` of a lint in it or of the group: an error all the same.
    let lib = "pub fn f() -> u8 {\n    return 1;\n}\n";
    let files = [("Cargo.toml", PACKAGE), ("src/lib.rs", lib)];
    let error = ["error needless_return src/lib.rs:2"];
    for later in
        [&["-A", "clippy::needless_return"][..], &["-A", "clippy::style"], &["-W", "clippy::needless_return"], &["-W", "clippy::style"]]
    {
        let args: Vec<&str> = ["-F", "clippy::style"].iter().chain(later).copied().collect();
        same_as_clippy(&files, &args, &error, true);
    }
    // The same from the manifest, which a lint of the command line comes after.
    let manifest = format!("{PACKAGE}[lints.clippy]\nstyle = {{ level = \"forbid\", priority = -1 }}\n");
    let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", lib)];
    for later in [&["-A", "clippy::needless_return"][..], &["-W", "clippy::needless_return"], &["-A", "clippy::style"]] {
        same_as_clippy(&files, later, &error, true);
    }
}

#[test]
fn the_command_line_sets_warnings_after_a_package_s_own_manifest() {
    // clippy 1.100.1 (2026-12-20), `[lints.rust] warnings = "allow"` in the package.
    let manifest = format!("{PACKAGE}[lints.rust]\nwarnings = \"allow\"\n");
    let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", "pub fn f() -> u8 {\n    return 1;\n}\n")];
    same_as_clippy(&files, &[], &[], false);
    same_as_clippy(&files, &["-W", "warnings"], &["warning needless_return src/lib.rs:2"], false);
    same_as_clippy(&files, &["-F", "warnings"], &["error needless_return src/lib.rs:2"], true);
    same_as_clippy(&files, &["-D", "warnings"], &["error needless_return src/lib.rs:2"], true);
}

/// #139. Each is what `cargo clippy` 1.100.1 gives (2026-12-23).
#[test]
fn the_last_warnings_flag_wins() {
    let code = "pub fn f() -> u8 {\n    return 1;\n}\n";
    let at = |level: &str, line: u8| format!("{level} needless_return src/lib.rs:{line}");
    let check = |manifest: &str, attrs: &str, flags: &[&str], level: Option<&str>| {
        let (manifest, lib) = (format!("{PACKAGE}{manifest}"), format!("{attrs}{code}"));
        let line = if attrs.is_empty() { 2 } else { 3 };
        let want: Vec<String> = level.iter().map(|level| at(level, line)).collect();
        let want: Vec<&str> = want.iter().map(String::as_str).collect();
        same_as_clippy(&[("Cargo.toml", &manifest), ("src/lib.rs", &lib)], flags, &want, level == Some("error"));
    };
    let (warning, error) = (Some("warning"), Some("error"));
    for (flags, plain, warn_attr) in [
        (&["-D", "warnings", "-A", "warnings"][..], None, None),
        (&["-A", "warnings", "-D", "warnings"], error, warning),
        (&["-D", "warnings", "-W", "warnings"], warning, warning),
        (&["-W", "warnings", "-D", "warnings"], error, warning),
        (&["-Dwarnings", "-Awarnings"], None, None),
        (&["-Awarnings", "-Dwarnings"], error, warning),
        (&["--deny=warnings", "--warn", "warnings"], warning, warning),
        (&["--warn", "warnings", "--deny=warnings"], error, warning),
        (&["-D", "warnings", "-A", "warnings", "-W", "warnings"], warning, warning),
        (&["-D", "warnings", "-W", "warnings", "-A", "warnings"], None, None),
        (&["-A", "warnings", "-W", "warnings"], warning, warning),
        // Nothing changes a `-F`, but a last `-A` keeps what an attribute puts at warn from being printed.
        (&["-F", "warnings", "-D", "warnings"], error, warning),
        (&["-F", "warnings", "-W", "warnings"], error, warning),
        (&["-F", "warnings", "-A", "warnings"], error, None),
    ] {
        check("", "", flags, plain);
        check("", "#![warn(warnings)]\n", flags, warn_attr);
        // The flags come after the manifest's.
        check("[lints.rust]\nwarnings = \"allow\"\n", "", flags, plain);
        check("[lints.rust]\nwarnings = \"deny\"\n", "", flags, plain);
    }
    // The manifest's is such a flag too.
    check("[lints.rust]\nwarnings = \"allow\"\n", "#![warn(warnings)]\n", &[], None);
    check("[lints.rust]\nwarnings = \"allow\"\n", "#![deny(warnings)]\n", &[], error);
    // It is for what is at warn alone, and not for `--force-warn`.
    check("", "", &["-D", "clippy::needless_return", "-D", "warnings", "-A", "warnings"], error);
    check("", "", &["--force-warn", "clippy::needless_return", "-D", "warnings", "-A", "warnings"], warning);
}

/// A lint at warn that `-A warnings` keeps from being printed isn't allowed: it counts for what is at deny. Each is what
/// `cargo clippy` 1.100.1 gives (2026-12-23).
#[test]
fn a_warning_that_is_not_printed_is_not_allowed() {
    let quiet = format!("{PACKAGE}[lints.rust]\nwarnings = \"allow\"\n");
    let after = "#![warn(warnings)]\n#[deny(clippy::items_after_test_module)]\n#[cfg(test)]\nmod tests {}\npub fn b() {}\n";
    let twice = "#![warn(warnings)]\n#![deny(clippy::duplicate_mod)]\n#[warn(clippy::duplicate_mod)]\n#[path = \"m.rs\"]\npub mod a;\n\
                 #[warn(clippy::duplicate_mod)]\n#[path = \"m.rs\"]\npub mod b;\n";
    for (manifest, flags) in [(PACKAGE, &["-A", "warnings"][..]), (&quiet, &[])] {
        let files = [("Cargo.toml", manifest), ("src/lib.rs", after)];
        same_as_clippy(&files, flags, &["error items_after_test_module src/lib.rs:4"], true);
        let files = [("Cargo.toml", manifest), ("src/lib.rs", twice), ("src/m.rs", "")];
        same_as_clippy(&files, flags, &["error duplicate_mod src/lib.rs:3"], true);
    }
    // At warn for the crate, none is printed.
    let warned = twice.replace("deny(", "warn(");
    same_as_clippy(&[("Cargo.toml", PACKAGE), ("src/lib.rs", &warned), ("src/m.rs", "")], &["-A", "warnings"], &[], false);
    // `needless_raw_string_hashes` looks only where `needless_raw_strings` is allowed.
    let raw = "#![warn(warnings)]\npub const A: &str = r#\"a\"#;\n";
    let files = [("Cargo.toml", PACKAGE), ("src/lib.rs", raw)];
    let hashes = ["-D", "clippy::needless_raw_string_hashes", "-A", "warnings"];
    same_as_clippy(&files, &[&["-W", "clippy::needless_raw_strings"][..], &hashes].concat(), &[], false);
    same_as_clippy(&files, &hashes, &["error needless_raw_string_hashes src/lib.rs:2"], true);
    let forced = [&["--force-warn", "clippy::needless_raw_strings"][..], &hashes].concat();
    same_as_clippy(&files, &forced, &["warning needless_raw_strings src/lib.rs:2"], false);
}

#[test]
fn the_last_warnings_flag_wins_for_a_file_of_no_package_too() {
    // `a.rs` is in no package, and has the workspace's levels: the flags come after those too.
    let manifest = "[workspace]\nmembers = []\n[workspace.lints.rust]\nwarnings = \"deny\"\n";
    let d = Dir::new();
    d.write("Cargo.toml", manifest);
    d.write("a.rs", "pub fn f() -> u8 {\n    return 1;\n}\n");
    for (flags, code, findings) in [
        (&[][..], 1, 1),
        (&["-W", "warnings"], 0, 1),
        (&["-A", "warnings"], 0, 0),
        (&["-D", "warnings", "-A", "warnings"], 0, 0),
        (&["-A", "warnings", "-D", "warnings"], 1, 1),
    ] {
        let out = d.nagz(flags);
        assert_eq!((out.status.code(), places(&out).len()), (Some(code), findings), "{flags:?}");
    }
}

#[test]
fn a_renamed_std_macro_is_left_alone_where_another_file_may_have_the_name() {
    // clippy 1.100.1 (2026-12-20): `p!` is the textual macro of `mac.rs`, not std's.
    let lib = "#[macro_use]\nmod mac;\n#[allow(unused_imports)]\nuse std::println as p;\npub fn f() {\n    p!(\"x\");\n}\n";
    let mac = "macro_rules! p {\n    ($($t:tt)*) => {};\n}\n";
    let files = [("Cargo.toml", PACKAGE), ("src/lib.rs", lib), ("src/mac.rs", mac)];
    same_as_clippy(&files, &["-W", "clippy::print_stdout"], &[], false);
    // With no macro of the package's, it is std's.
    let files = [("Cargo.toml", PACKAGE), ("src/lib.rs", "use std::println as p;\npub fn f() {\n    p!(\"x\");\n}\n")];
    same_as_clippy(&files, &["-W", "clippy::print_stdout"], &["warning print_stdout src/lib.rs:3"], false);
}

#[test]
fn restriction_on_the_command_line_is_a_finding_that_a_later_allow_keeps() {
    // clippy 1.100.1 (2026-12-21): `-W clippy::restriction` warns of itself, and a later `-A clippy::restriction` doesn't
    // take that back.
    let manifest = format!("{PACKAGE}[lints.rust]\ndead_code = \"allow\"\n");
    let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", "/// Docs.\nfn named() {}\n")];
    let want = ["warning blanket_clippy_restriction_lints src/lib.rs:1"];
    same_as_clippy(&files, &["-W", "clippy::restriction"], &want, false);
    same_as_clippy(&files, &["-Wclippy::restriction", "-A", "clippy::restriction"], &want, false);
    same_as_clippy(&files, &["-A", "clippy::restriction"], &[], false);
}

const SCRIPT: &str =
    "fn main() {\n    let dir = std::path::Path::new(env!(\"CARGO_MANIFEST_DIR\")).join(\"src/tests/cases\");\n    list(&dir);\n}\n";
const MADE: &str = "include!(concat!(env!(\"OUT_DIR\"), \"/cases.rs\"));\n";
const CASE: &str = "fn error_of(o: Option<u8>) -> u8 { o.unwrap() }\n#[test]\nfn t() { error_of(None); }\n";

/// The findings of `nagz . -D warnings` on a package with `allow-unwrap-in-tests` and `files`, each as `<path>:<line>`, and the notes.
fn with_a_script(files: &[(&str, &str)]) -> (Vec<String>, Vec<String>) {
    let d = Dir::new();
    d.write("Cargo.toml", DENY_UNWRAP);
    d.write("clippy.toml", "allow-unwrap-in-tests = true\n");
    for (path, text) in files {
        d.write(path, text);
    }
    let out = d.nagz(&["-D", "warnings"]);
    let found: Vec<String> = places(&out).iter().map(|at| at.rsplit_once(':').map_or(at.clone(), |(line, _)| line.to_string())).collect();
    assert_eq!(out.status.code(), Some(i32::from(!found.is_empty())), "{files:#?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    // Every lint is on, and those that need types aren't checked here.
    let notes = stderr.lines().filter_map(|l| l.strip_prefix("note: ")).filter(|note| !note.starts_with("only a run with --types"));
    (found, notes.map(String::from).collect())
}

/// #101: the helper in the case isn't in a `#[test]`, so only the `#[cfg(test)]` above the `include!` makes it test code.
#[test]
fn a_file_that_a_build_script_s_module_loads_has_the_levels_of_that_module() {
    let tests = format!("mod cases {{\n{MADE}}}\n");
    let lib = "#[cfg(test)]\nmod tests;\n";
    let case = "src/tests/cases/words.rs";
    let named = "fn main() { list(\"checks/cases\"); }\n";
    let note =
        |at: &str, by: &str| format!("{at}: a guess: 1 file here linted as what the `include!` of a build script's output in `{by}` loads");
    let by_tests = note("src/tests/cases", "src/tests.rs");
    let inline = format!("#[cfg(test)]\nmod tests {{\n{MADE}}}\n");
    let on_call = format!("mod tests {{\n#[cfg(test)]\n{MADE}}}\n");
    let of_level = format!("#[allow(clippy::unwrap_used)]\nmod tests {{\n{MADE}}}\n");
    let inner = format!("#![allow(clippy::unwrap_used)]\n{MADE}");
    for (files, want) in [
        // By where the modules of `mod cases` live, whatever the script says.
        (vec![("build.rs", SCRIPT), ("src/lib.rs", lib), ("src/tests.rs", &tests), (case, CASE)], &by_tests),
        (vec![("build.rs", "fn main() {}\n"), ("src/lib.rs", lib), ("src/tests.rs", &tests), (case, CASE)], &by_tests),
        // The nearest `include!` counts, and not another that has no `cfg(test)`.
        (
            vec![
                ("build.rs", SCRIPT),
                ("src/lib.rs", &format!("mod bindings {{\n{MADE}}}\n{lib}")),
                ("src/tests.rs", &tests),
                (case, CASE),
            ],
            &by_tests,
        ),
        (vec![("build.rs", SCRIPT), ("src/lib.rs", &inline), ("src/tests/a.rs", CASE)], &note("src/tests", "src/lib.rs")),
        (vec![("build.rs", SCRIPT), ("src/lib.rs", &on_call), ("src/tests/a.rs", CASE)], &note("src/tests", "src/lib.rs")),
        (vec![("build.rs", SCRIPT), ("src/lib.rs", &of_level), ("src/tests/a.rs", CASE)], &note("src/tests", "src/lib.rs")),
        // By what the script names.
        (vec![("build.rs", named), ("src/lib.rs", &inline), ("checks/cases/a.rs", CASE)], &note("checks/cases", "src/lib.rs")),
        (vec![("build.rs", named), ("tests/all.rs", &inner), ("checks/cases/a.rs", CASE)], &note("checks/cases", "tests/all.rs")),
    ] {
        assert_eq!(with_a_script(&files), (vec![], vec![want.clone()]), "{files:#?}");
    }
    // What the file loads itself is had as it is, and counts with it.
    let files =
        [("build.rs", SCRIPT), ("src/lib.rs", lib), ("src/tests.rs", &tests), (case, "mod more;\n"), ("src/tests/cases/more.rs", CASE)];
    assert_eq!(with_a_script(&files), (vec![], vec![by_tests.replace("1 file ", "2 files ")]));
}

#[test]
fn a_file_that_no_build_script_s_module_is_guessed_to_load_is_linted_by_itself_and_named() {
    let tests = format!("mod cases {{\n{MADE}}}\n");
    let lib = "#[cfg(test)]\nmod tests;\n";
    let alone = |path: &str| {
        let why = "linted by itself: no crate is seen to load it, so the levels and `cfg(test)` of its modules are unknown";
        (vec![format!("{path}:1")], vec![format!("{path}: {why}")])
    };
    // Beside the root of a crate, where any file may be, though the script names the directory.
    let root = format!("#[cfg(test)]\n{MADE}");
    let names_src = "fn main() { list(\"src\"); }\n";
    assert_eq!(with_a_script(&[("build.rs", names_src), ("src/lib.rs", &root), ("src/old.rs", UNWRAP)]), alone("src/old.rs"));
    // Elsewhere in the package, or with no build script.
    let files = [("build.rs", SCRIPT), ("src/lib.rs", lib), ("src/tests.rs", &tests), ("src/net/old.rs", UNWRAP)];
    assert_eq!(with_a_script(&files), alone("src/net/old.rs"));
    let files = [("src/lib.rs", lib), ("src/tests.rs", &tests), ("src/tests/cases/words.rs", UNWRAP)];
    assert_eq!(with_a_script(&files), alone("src/tests/cases/words.rs"));
    // One without a finding isn't named.
    assert_eq!(with_a_script(&[("src/lib.rs", ""), ("src/old.rs", "pub fn quiet() {}\n")]), (vec![], vec![]));
    // The module that loads it isn't for tests: its findings stay.
    let plain = format!("mod cases {{\n{MADE}}}\n");
    let (found, notes) = with_a_script(&[("build.rs", SCRIPT), ("src/lib.rs", &plain), ("src/cases/a.rs", UNWRAP)]);
    assert_eq!((found, notes.len()), (vec!["src/cases/a.rs:1".to_string()], 1));
    // A file that a crate is seen to load has the levels of that `mod`, whatever is guessed of those beside it.
    let both = format!("mod cases;\n{lib}");
    let files = [
        ("build.rs", "fn main() { list(\"src/cases\"); }\n"),
        ("src/lib.rs", &both),
        ("src/tests.rs", &tests),
        ("src/cases/mod.rs", UNWRAP),
    ];
    assert_eq!(with_a_script(&files), (vec!["src/cases/mod.rs:1".to_string()], vec![]));
}

/// The `#[cfg(test)]` above the `include!` goes: `--base` finds what that adds in a file that didn't change.
#[test]
fn base_follows_a_change_to_the_module_that_loads_a_build_script_s_files() {
    let d = Dir::new();
    d.write("Cargo.toml", DENY_UNWRAP);
    d.write("clippy.toml", "allow-unwrap-in-tests = true\n");
    d.write("build.rs", "fn main() { list(\"checks\"); }\n");
    d.write("src/lib.rs", "#[cfg(test)]\nmod tests;\n");
    d.write("src/tests.rs", MADE);
    d.write("checks/a.rs", UNWRAP);
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "base"]);
    for (path, text, back) in [
        ("src/lib.rs", "mod tests;\n", "#[cfg(test)]\nmod tests;\n"),
        ("src/tests.rs", "\n", MADE),
        ("build.rs", "fn main() {}\n", "fn main() { list(\"checks\"); }\n"),
    ] {
        assert_eq!(places(&d.nagz(&["--base", "main"])), [""; 0]);
        d.write(path, text);
        let out = d.nagz(&["--base", "main"]);
        assert_eq!((places(&out), out.status.code()), (vec!["checks/a.rs:1:33".to_string()], Some(1)), "{path}");
        assert_eq!(String::from_utf8_lossy(&out.stderr).matches("note: checks").count(), 1, "{path}");
        d.write(path, back);
    }
}

/// A crate in the directory `photos`, a workspace of its own, with an `unwrap()` in its tests.
fn nested() -> Dir {
    let d = Dir::new();
    d.write("photos/Cargo.toml", &format!("{DENY_UNWRAP}[workspace]\n"));
    d.write("photos/src/lib.rs", &format!("#[cfg(test)]\nmod tests {{\n    {UNWRAP}}}\n"));
    d
}

const NOT_IN_TESTS: &str = "allow-unwrap-in-tests = false\n";

/// #99. As clippy 1.100.1 looks for the file (`lookup_conf_file`), and as `cargo clippy` answers for the first two (2026-12-23).
#[test]
fn a_clippy_toml_above_the_root_counts_until_a_nearer_one_does() {
    let d = nested();
    let code = |d: &Dir| d.nagz_in("photos", None, &[]).status.code();
    assert_eq!(code(&d), Some(1));
    d.write("clippy.toml", ALLOW_IN_TESTS);
    assert_eq!(code(&d), Some(0));
    // A directory of that name is none, and `.clippy.toml` comes first.
    d.write("photos/clippy.toml/x", "");
    assert_eq!(code(&d), Some(0));
    d.write(".clippy.toml", NOT_IN_TESTS);
    let out = d.nagz_in("photos", None, &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr.contains("/clippy.toml: clippy reads the `.clippy.toml` beside it"), "{stderr}");
    std::fs::remove_dir_all(d.0.join("photos/clippy.toml")).expect("a directory of ours");
    d.write("photos/clippy.toml", ALLOW_IN_TESTS);
    assert_eq!(code(&d), Some(0));
    // From further up, and one that clippy refuses.
    let d = nested();
    d.write("clippy.toml", ALLOW_IN_TESTS);
    d.write("photos/deep/er/Cargo.toml", &format!("{DENY_UNWRAP}[workspace]\n"));
    d.write("photos/deep/er/src/lib.rs", &format!("#[cfg(test)]\nmod tests {{\n    {UNWRAP}}}\n"));
    assert_eq!(d.nagz_in("photos/deep/er", None, &[]).status.code(), Some(0));
    d.write("clippy.toml", "allow-unwrap-in-tests = true\nno-such-key = 1\n");
    d.write("photos/src/lib.rs", "");
    assert_eq!(code(&d), Some(4));
}

/// #99. As `cargo clippy` 1.100.1 reads the variable (2026-12-23): from the workspace's root, and then upwards.
#[test]
fn clippy_conf_dir_is_where_the_search_starts_for_every_package() {
    let d = nested();
    d.write("photos/clippy.toml", NOT_IN_TESTS);
    d.write("photos/conf/clippy.toml", ALLOW_IN_TESTS);
    d.write("photos/conf/empty/x", "");
    d.write("conf/clippy.toml", ALLOW_IN_TESTS);
    let absolute = d.0.join("conf").to_string_lossy().into_owned();
    for (dir, want) in [
        ("conf", 0),
        ("conf/empty", 0),
        ("conf/clippy.toml", 0),
        ("../conf", 0),
        (absolute.as_str(), 0),
        ("src", 1),
        (".", 1),
        ("", 2),
        ("nowhere", 2),
    ] {
        let out = d.nagz_in("photos", Some(dir), &[]);
        assert_eq!(out.status.code(), Some(want), "{dir:?}: {}", String::from_utf8_lossy(&out.stderr));
    }
}

/// #99: what a change above the root, or in `CLIPPY_CONF_DIR`, adds in files that it didn't touch.
#[test]
fn base_reads_a_clippy_toml_above_the_root_as_the_base_had_it() {
    for (file, conf_dir) in [("clippy.toml", None), ("conf/clippy.toml", Some("../conf")), ("photos/conf/clippy.toml", Some("conf"))] {
        let d = nested();
        d.write(file, ALLOW_IN_TESTS);
        // With a link in the tree, a path from outside of it is one more that has to be told apart.
        #[cfg(unix)]
        link(&d, "lib.rs", "photos/src/again.rs");
        d.git(&["init", "-q", "-b", "main"]);
        d.git(&["add", "-A"]);
        d.git(&["commit", "-q", "-m", "all"]);
        let run = || {
            let out = d.nagz_in("photos", conf_dir, &["--base", "main"]);
            (places(&out).len(), out.status.code())
        };
        assert_eq!(run(), (0, Some(0)), "{file}");
        d.write("photos/src/lib.rs", &format!("#[cfg(test)]\nmod tests {{\n    {UNWRAP}    pub fn g() {{}}\n}}\n"));
        assert_eq!(run(), (0, Some(0)), "{file}: allowed on both sides");
        d.write(file, NOT_IN_TESTS);
        assert_eq!(run(), (1, Some(1)), "{file}: allowed at the base only");
        d.git(&["checkout", "-q", "photos/src/lib.rs"]);
        assert_eq!(run(), (1, Some(1)), "{file}: and nothing else changed");
        std::fs::remove_file(d.0.join(file)).expect("a file of ours");
        assert_eq!(run(), (1, Some(1)), "{file}: gone");
        // What the base had already is no news.
        d.git(&["commit", "-q", "-a", "-m", "gone"]);
        assert_eq!(run(), (0, Some(0)), "{file}: gone at the base too");
        d.write(file, ALLOW_IN_TESTS);
        assert_eq!(run(), (0, Some(0)), "{file}: added");
    }
    // Above the repository there is no base: the disk's counts on both sides.
    let d = nested();
    let inner = Dir(d.0.join("photos"));
    inner.git(&["init", "-q", "-b", "main"]);
    inner.git(&["add", "-A"]);
    inner.git(&["commit", "-q", "-m", "all"]);
    for text in [ALLOW_IN_TESTS, NOT_IN_TESTS] {
        d.write("clippy.toml", text);
        assert_eq!(inner.nagz(&["--base", "main"]).stdout, b"", "{text}");
    }
}

/// The files are those with a finding of real clippy: what loads a file by its name says more than a build script's module, whose
/// `include!` is under a `cfg(test)` or an `allow`.
#[test]
fn a_file_that_other_code_names_is_not_guessed_to_be_a_build_script_s() {
    let allowed = format!("#![allow(clippy::unwrap_used)]\n{MADE}");
    let for_tests = |more: &str| format!("{more}#[cfg(test)]\nmod t {{\n{MADE}}}\n");
    let bind = |more: &str| format!("{more}#[allow(clippy::unwrap_used)]\npub mod bind {{\n{MADE}}}\n");
    let mods = "macro_rules! mods { ($($m:ident)*) => { $(pub mod $m;)* } }\npub mod sys { mods!(a b); }\n";
    let near = format!("include!(\"net/a.rs\");\n#[cfg(test)]\n{MADE}");
    let (named, nothing) = ("fn main() { println!(\"cargo:rerun-if-changed=src/sys\"); }\n", "fn main() {}\n");
    for (script, files, want) in [
        (nothing, vec![("src/lib.rs", "pub mod net;\n"), ("src/net.rs", &*near), ("src/net/a.rs", UNWRAP)], &["src/net/a.rs"][..]),
        (named, vec![("src/lib.rs", &*for_tests("include!(\"sys/a.rs\");\n")), ("src/sys/a.rs", UNWRAP)], &["src/sys/a.rs"]),
        (
            named,
            vec![
                ("src/lib.rs", "pub mod sys;\npub mod bindings;\n"),
                ("src/bindings.rs", &*allowed),
                ("src/sys.rs", "include!(\"sys/imp.rs\");\n"),
                ("src/sys/imp.rs", UNWRAP),
            ],
            &["src/sys/imp.rs"],
        ),
        (named, vec![("src/lib.rs", &*bind(mods)), ("src/sys/a.rs", UNWRAP), ("src/sys/b.rs", UNWRAP)], &["src/sys/a.rs", "src/sys/b.rs"]),
        // Not run with clippy: what it loads isn't in the tree.
        (named, vec![("src/lib.rs", &*bind("automod::dir!(pub \"src/sys\");\n")), ("src/sys/a.rs", UNWRAP)], &["src/sys/a.rs"]),
        // What the named file loads comes with it.
        (
            named,
            vec![("src/lib.rs", &*for_tests("include!(\"sys/a.rs\");\n")), ("src/sys/a.rs", "mod b;\n"), ("src/sys/b.rs", UNWRAP)],
            &["src/sys/b.rs"],
        ),
    ] {
        let files: Vec<_> = files.into_iter().chain([("build.rs", script)]).collect();
        let (found, notes) = with_a_script(&files);
        assert_eq!(found, want.iter().map(|path| format!("{path}:1")).collect::<Vec<_>>(), "{files:#?}");
        // A crate is seen to have those that a macro of its own writes the `mod` of.
        let alone = if files.iter().any(|(_, text)| text.contains("mods!")) { 0 } else { want.len() };
        assert!(notes.len() == alone && notes.iter().all(|note| note.contains(": linted by itself:")), "{notes:?}");
    }
    // An `include!` of the build script's own counts, and the strings in its macros don't: they are what the guess goes by.
    let own = "include!(\"src/sys/a.rs\");\nfn main() {}\n";
    let lib = for_tests("");
    assert_eq!(with_a_script(&[("build.rs", own), ("src/lib.rs", &lib), ("src/sys/a.rs", UNWRAP)]).0, ["src/sys/a.rs:1"]);
    let logs = "fn main() { log!(\"src/sys\"); }\n";
    assert_eq!(with_a_script(&[("build.rs", logs), ("src/lib.rs", &lib), ("src/sys/a.rs", UNWRAP)]).0, [""; 0]);
}

/// The files are those with a finding of real clippy. The script names `src/cmds`, which one module has for tests and another not.
#[test]
fn a_file_that_one_of_two_modules_may_load_has_the_levels_of_each() {
    let tests = format!("#[cfg(test)]\nmod tests {{\npub mod cases {{\n{MADE}}}\n}}\n");
    let script = "fn main() { list(\"src/cmds\"); list(\"src/tests/cases\"); }\n";
    let case = |lib: &str, more: &[(&str, &str)]| {
        let lib = format!("{lib}{tests}");
        let files = [("build.rs", script), ("src/lib.rs", &*lib), ("src/cmds/add.rs", UNWRAP), ("src/tests/cases/x.rs", UNWRAP)];
        with_a_script(&files.into_iter().chain(more.iter().copied()).collect::<Vec<_>>())
    };
    let (found, notes) = case("pub mod registry;\n", &[("src/registry.rs", MADE)]);
    assert_eq!(found, ["src/cmds/add.rs:1"]);
    assert!(notes[0].ends_with("in `src/lib.rs` or `src/registry.rs` loads"), "{notes:?}");
    // The other one is known to be there, and not what it hands down: the file is linted by itself too.
    for lib in [
        format!("macro_rules! id {{ ($($t:tt)*) => {{ $($t)* }} }}\nid! {{ pub mod cmds {{ {MADE} }} }}\n"),
        "pub mod cmds { include!(env!(\"LIST\")); }\n".to_string(),
        format!("pub fn run() {{ {MADE} add::f(None); }}\n"),
    ] {
        let (found, notes) = case(&lib, &[]);
        assert_eq!(found, ["src/cmds/add.rs:1"], "{lib}");
        assert!(notes[0].starts_with("src/cmds: a guess: 1 file") && notes[0].contains("and by themselves too"), "{notes:?}");
        assert!(notes[1].starts_with("src/tests/cases: a guess: 1 file") && notes[1].ends_with(" loads"), "{notes:?}");
    }
}

/// A file that didn't change is guessed about anew when one that did names it, or no longer does.
#[test]
fn base_follows_a_change_to_what_names_a_file() {
    let d = Dir::new();
    d.write("Cargo.toml", DENY_UNWRAP);
    d.write("clippy.toml", "allow-unwrap-in-tests = true\n");
    d.write("build.rs", "fn main() { list(\"src/sys\"); }\n");
    d.write("src/lib.rs", &format!("pub mod m;\n#[cfg(test)]\nmod t {{\n{MADE}}}\n"));
    d.write("src/m.rs", "");
    d.write("src/sys/a.rs", UNWRAP);
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "base"]);
    for text in ["include!(\"sys/a.rs\");\n", "mods!(a);\n", "include!(env!(\"LIST\"));\n"] {
        d.write("src/m.rs", text);
        assert_eq!(places(&d.nagz(&["--base", "main"])), ["src/sys/a.rs:1:33"], "{text}");
    }
    d.git(&["commit", "-q", "-am", "names it"]);
    d.write("src/m.rs", "");
    assert_eq!(places(&d.nagz(&["--base", "main"])), [""; 0]);
}

/// #42 (4): with another target named, a level holds only where that one and this machine's, which build scripts are for, agree.
#[test]
fn a_cfg_attr_for_a_target_counts_the_target_that_cargo_builds_for() {
    let d = Dir::new();
    d.write("Cargo.toml", "[package]\nname = \"a\"\n");
    let os = std::env::consts::OS;
    let text =
        format!("#[cfg_attr(target_os = \"{os}\", warn(clippy::unwrap_used))]\npub fn f(o: Option<u8>) -> u8 {{\n    o.unwrap()\n}}\n");
    d.write("src/lib.rs", &text);
    let finds = |target: Option<&str>| {
        let mut nagz = Command::new(env!("CARGO_BIN_EXE_nagz"));
        nagz.arg(&d.0).args(["--preview", "all"]).env_remove("CLIPPY_CONF_DIR").env_remove("CARGO_BUILD_TARGET");
        let out = nagz.envs(target.map(|t| ("CARGO_BUILD_TARGET", t))).output().expect("nagz runs");
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        String::from_utf8_lossy(&out.stdout).contains("clippy::unwrap_used")
    };
    assert_eq!([None, Some(""), Some("wasm32-unknown-unknown")].map(finds), [true, true, false]);
    d.write(".cargo/config.toml", "[build]\ntarget = \"wasm32-unknown-unknown\"\n");
    assert!(!finds(None));
}

/// #155: a file that a crate loads under more `cfg`s than 64, one for each feature, is linted in each: it is no error.
#[test]
fn a_file_under_more_than_64_feature_cfgs_is_linted() {
    let d = Dir::new();
    let names: Vec<String> = (0..70).map(|i| format!("f{i}")).collect();
    let features: String = names.iter().map(|f| format!("{f} = []\n")).collect();
    d.write("Cargo.toml", &format!("[package]\nname = \"a\"\n[features]\n{features}"));
    let mods: String = names.iter().map(|f| format!("#[cfg(feature = \"{f}\")]\n#[path = \"shared.rs\"]\nmod m_{f};\n")).collect();
    d.write("src/lib.rs", &format!("#![warn(clippy::unwrap_used)]\n{mods}"));
    d.write("src/shared.rs", "pub fn f(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n");
    let out = d.nagz(&["--preview", "all", "--check-cfg-off"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("wasn't checked") && out.status.code() != Some(4), "{stderr}");
    assert_eq!(places(&out), ["src/shared.rs:2:5"], "{out:?}");
}

/// The default build has no types, and doesn't answer as if it had.
#[cfg(not(feature = "types"))]
#[test]
fn types_need_their_feature() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_nagz")).args([".", "--types"]).output().expect("nagz runs");
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty() && String::from_utf8_lossy(&out.stderr).contains("--features types"));
}

/// What nagz says of `d` under the environment `vars`, without the levels that this process has in its own: the exit code, each
/// finding as `file:line: level: lint`, and stderr.
fn under(d: &Dir, vars: &[(&str, &str)], args: &[&str]) -> (Option<i32>, Vec<String>, String) {
    let mut nagz = Command::new(env!("CARGO_BIN_EXE_nagz"));
    nagz.arg(&d.0).args(args).env_remove("CLIPPY_CONF_DIR").env_remove("CARGO_BUILD_TARGET");
    nagz.env_remove("RUSTFLAGS").env_remove("CARGO_ENCODED_RUSTFLAGS").envs(vars.iter().copied());
    let out = nagz.output().expect("nagz runs");
    let text = String::from_utf8(out.stdout).unwrap();
    let found = text.lines().filter_map(|line| {
        let json: serde_json::Value = serde_json::from_str(line).ok()?;
        let span = &json["spans"][0];
        let said = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_string();
        Some(format!("{}:{}: {}: {}", said(&span["file_name"]), span["line_start"], said(&json["level"]), said(&json["code"]["code"])))
    });
    (out.status.code(), found.collect(), String::from_utf8_lossy(&out.stderr).into_owned())
}

const JSON: [&str; 4] = ["--preview", "all", "--message-format", "json"];

/// #106: `RUSTFLAGS` gives levels as cargo hands them to clippy: after `[lints]` and before the command line's own; the encoded
/// variable wins over the plain one.
#[test]
fn rustflags_give_levels() {
    let d = Dir::new();
    d.write("Cargo.toml", "[package]\nname = \"a\"\nedition = \"2021\"\n");
    d.write("src/lib.rs", "pub fn f(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n");
    let run = |vars: &[(&str, &str)], args: &[&str]| under(&d, vars, &[&["--preview", "clippy::unwrap_used"], args].concat()).0;
    assert_eq!(run(&[], &[]), Some(0));
    assert_eq!(run(&[("RUSTFLAGS", "-D clippy::unwrap_used")], &[]), Some(1));
    assert_eq!(run(&[("RUSTFLAGS", "-Dclippy::unwrap_used")], &["-A", "clippy::unwrap_used"]), Some(0));
    let both = [("RUSTFLAGS", "-D clippy::unwrap_used"), ("CARGO_ENCODED_RUSTFLAGS", "-A\x1fclippy::unwrap_used")];
    assert_eq!(run(&both, &[]), Some(0));
    assert_eq!(run(&[("RUSTFLAGS", "-C opt-level=3 -D unused_variables")], &[]), Some(0));
}

/// Each is clippy 1.100.1's answer (2026-12-23) for the same crate and flags.
#[test]
fn cap_lints_in_rustflags_caps_every_level_but_force_warn() {
    let d = Dir::new();
    d.write("Cargo.toml", "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n");
    d.write(
        "src/lib.rs",
        "pub fn f(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\npub fn g(c: bool) -> bool {\n    if c { true } else { false }\n}\n\
         #[deny(clippy::todo)]\npub fn h() {\n    todo!()\n}\n",
    );
    // The levels of the `unwrap`, the `needless_bool` and the `todo!`.
    let all = |levels: [&str; 3]| {
        let lints = [(2, "unwrap_used"), (5, "needless_bool"), (9, "todo")];
        let found = levels.iter().zip(lints).filter(|(level, _)| !level.is_empty());
        found.map(|(level, (line, lint))| format!("src/lib.rs:{line}: {level}: clippy::{lint}")).collect::<Vec<_>>()
    };
    let (e, w) = ("error", "warning");
    for (flags, args, code, levels) in [
        ("-D clippy::unwrap_used -Dwarnings --cap-lints=allow", &[][..], 0, ["", "", ""]),
        ("-D clippy::unwrap_used -Dwarnings --cap-lints=warn", &[], 0, [w, w, w]),
        ("-D clippy::unwrap_used -Dwarnings --cap-lints=deny", &[], 1, [e, e, e]),
        ("-F clippy::unwrap_used --cap-lints warn", &[], 0, [w, w, w]),
        ("-F clippy::unwrap_used --cap-lints deny", &[], 1, [e, w, e]),
        ("--force-warn clippy::unwrap_used -Dwarnings --cap-lints=allow", &[], 0, [w, "", ""]),
        ("--force-warn clippy::unwrap_used -Dwarnings --cap-lints=warn", &[], 0, [w, w, w]),
        ("--force-warn clippy::all --cap-lints allow", &[], 0, ["", w, ""]),
        ("--cap-lints=warn -A warnings", &[], 0, ["", "", ""]),
        ("--cap-lints=warn", &["-D", "warnings"], 0, ["", w, w]),
        ("--cap-lints=allow", &["--force-warn", "clippy::unwrap_used"], 0, ["", "", ""]),
    ] {
        let (got, found, err) = under(&d, &[("RUSTFLAGS", flags)], &[&JSON[..], args].concat());
        assert_eq!((got, found), (Some(code), all(levels)), "{flags} {args:?}: {err}");
    }
    let (code, _, err) = under(&d, &[("RUSTFLAGS", "--cap-lints=nope")], &[]);
    assert!(code == Some(2) && err.contains("--cap-lints nope"), "{err}");
    let (code, _, err) = under(&d, &[("RUSTFLAGS", "-D clippy::no_such -D no_such")], &JSON);
    assert!(code == Some(1) && err.contains("so it wasn't checked: clippy::no_such\n"), "{err}");
}

/// A manifest's deny of a lint that nagz doesn't check is no failure where a cap makes it a warning for clippy.
#[test]
fn a_cap_counts_for_what_was_not_checked() {
    let d = Dir::new();
    let other = ["--preview", "clippy::needless_bool"];
    d.write("Cargo.toml", "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[lints.clippy]\nmodule_name_repetitions = \"deny\"\ntodo = \"deny\"\n");
    d.write("src/lib.rs", "pub fn f() {}\n");
    assert_eq!(under(&d, &[], &other).0, Some(4));
    assert_eq!(under(&d, &[("RUSTFLAGS", "--cap-lints=warn")], &other).0, Some(0));
    d.write("build.rs", "fn main() {}\n");
    let to_target = [("RUSTFLAGS", "--cap-lints=warn"), ("CARGO_BUILD_TARGET", "aarch64-apple-darwin")];
    assert_eq!(under(&d, &to_target, &other).0, Some(4), "the build script has no cap");
}

/// Cargo gives `RUSTFLAGS` to no build script and no proc macro when a target is named, this machine's too. Each is clippy
/// 1.100.1's answer (2026-12-23).
#[test]
fn rustflags_are_not_for_host_crates_when_a_target_is_named() {
    let host = ("CARGO_BUILD_TARGET", "host-tuple");
    let deny = ("RUSTFLAGS", "-D clippy::unwrap_used");
    let unwrap = "fn main() {\n    let o = Some(1);\n    let _ = o.unwrap();\n}\n";
    let in_mod = "pub fn _f(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n";
    let run = |d: &Dir, vars: &[(&str, &str)], args: &[&str]| {
        let args = [&["--preview", "clippy::unwrap_used", "--message-format", "json"], args].concat();
        let (code, found, err) = under(d, vars, &args);
        let files = found.iter().map(|f| f.split(": clippy").next().unwrap_or_default().to_string()).collect::<Vec<_>>();
        assert!(code.is_some_and(|c| c < 2), "{err}");
        files
    };

    let d = Dir::new();
    d.write("Cargo.toml", "[package]\nname = \"b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n");
    d.write("build.rs", unwrap);
    d.write("src/lib.rs", in_mod);
    assert_eq!(run(&d, &[deny], &[]), ["build.rs:3: error", "src/lib.rs:2: error"]);
    assert_eq!(run(&d, &[deny, host], &[]), ["src/lib.rs:2: error"]);
    assert_eq!(run(&d, &[("RUSTFLAGS", "--force-warn clippy::unwrap_used"), host], &[]), ["src/lib.rs:2: warning"]);
    // The command line's levels are for every crate, and a cap in the variable isn't.
    let args = ["-D", "clippy::unwrap_used"];
    assert_eq!(run(&d, &[("RUSTFLAGS", "--cap-lints=warn"), host], &args), ["build.rs:3: error", "src/lib.rs:2: warning"]);
    for target in ["\"host-tuple\"", "[\"aarch64-apple-darwin\"]"] {
        d.write(".cargo/config.toml", &format!("[build]\ntarget = {target}\n"));
        assert_eq!(run(&d, &[deny], &[]), ["src/lib.rs:2: error"], "{target}");
    }
    d.write(".cargo/config.toml", "[build]\njobs = 1\n");
    assert_eq!(run(&d, &[deny], &[]), ["build.rs:3: error", "src/lib.rs:2: error"]);

    // The library alone is the proc macro: its modules are too, and the package's binary and test are not.
    let d = Dir::new();
    d.write("Cargo.toml", "[package]\nname = \"pm\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[lib]\nproc-macro = true\n[workspace]\n");
    d.write("src/lib.rs", "mod inner;\n");
    d.write("src/inner.rs", in_mod);
    d.write("src/main.rs", unwrap);
    d.write("tests/t.rs", "#[test]\nfn t() {\n    let o = Some(1);\n    let _ = o.unwrap();\n}\n");
    assert_eq!(run(&d, &[deny], &[]), ["src/inner.rs:2: error", "src/main.rs:3: error", "tests/t.rs:4: error"]);
    assert_eq!(run(&d, &[deny, host], &[]), ["src/main.rs:3: error", "tests/t.rs:4: error"]);
}

/// Review of #165: a build script and a proc macro have levels of their own then, and what a library hands on as any crate has it.
#[test]
fn a_build_script_and_a_proc_macro_see_what_a_library_hands_on_under_a_named_target() {
    let d = Dir::new();
    d.write("Cargo.toml", "[workspace]\nresolver = \"2\"\nmembers = [\"shim\", \"app\", \"pm\"]\n");
    d.write("clippy.toml", "disallowed-methods = [\"std::time::Instant::now\"]\n");
    let package = |name: &str, rest: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2021\"\n{rest}");
    let shim = "clock_shim = { path = \"../shim\" }\n";
    let now = "    let _ = clock_shim::Instant::now();\n";
    d.write("shim/Cargo.toml", &package("clock_shim", ""));
    d.write("shim/src/lib.rs", "pub use std::time::Instant;\n");
    d.write("app/Cargo.toml", &package("app", &format!("[build-dependencies]\n{shim}")));
    d.write("app/build.rs", &format!("fn main() {{\n{now}}}\n"));
    d.write("app/src/lib.rs", "");
    d.write("pm/Cargo.toml", &package("pm", &format!("[lib]\nproc-macro = true\n[dependencies]\n{shim}")));
    let pm = "#[proc_macro]\npub fn p(input: proc_macro::TokenStream) -> proc_macro::TokenStream {\n";
    d.write("pm/src/lib.rs", &format!("{pm}{now}    input\n}}\n"));
    let flags = ("RUSTFLAGS", "-Wclippy::todo");
    let warned = ["app/build.rs:2: warning: clippy::disallowed_methods", "pm/src/lib.rs:3: warning: clippy::disallowed_methods"];
    for vars in [&[][..], &[flags], &[flags, ("CARGO_BUILD_TARGET", "aarch64-apple-darwin")]] {
        let (_, found, err) = under(&d, vars, &["--preview", "clippy::disallowed_methods", "--message-format", "json"]);
        assert_eq!(found, warned, "{vars:?}: {err}");
    }
}

/// A package that calls `clock_shim`, one of a registry, and `Cargo.lock` and cargo's directory with it, unpacked with `lib` for a source.
fn with_a_registry(lib: &str, calls: &str) -> Dir {
    let d = Dir::new();
    d.write("Cargo.toml", "[package]\nname = \"gallery\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nclock-shim = \"0.1\"\n");
    d.write("clippy.toml", "disallowed-methods = [\"std::time::Instant::now\", \"std::time::SystemTime::now\", \"std::thread::sleep\"]\n");
    d.write("src/lib.rs", calls);
    d.write("Cargo.lock", &locked("0.1.0"));
    unpack(&d, "0.1.0", lib);
    d
}

const REGISTRY: &str = "registry+https://github.com/rust-lang/crates.io-index";

fn locked(version: &str) -> String {
    let gallery = "[[package]]\nname = \"gallery\"\nversion = \"0.1.0\"\ndependencies = [\n \"clock-shim\",\n]\n";
    format!("version = 4\n\n[[package]]\nname = \"clock-shim\"\nversion = \"{version}\"\nsource = \"{REGISTRY}\"\n\n{gallery}")
}

fn unpack(d: &Dir, version: &str, lib: &str) {
    let at = format!("home/registry/src/index.crates.io-0/clock-shim-{version}");
    d.write(
        &format!("{at}/Cargo.toml"),
        &format!("[package]\nname = \"clock-shim\"\nversion = \"{version}\"\nedition = \"2024\"\nbuild = false\n"),
    );
    d.write(&format!("{at}/src/lib.rs"), lib);
}

/// The exit code, the lines of `src/lib.rs` with a disallowed method, and what wasn't checked.
fn disallowed(d: &Dir, args: &[&str]) -> (Option<i32>, Vec<String>, String) {
    let home = d.0.join("home");
    let args = [&["--preview", "clippy::disallowed_methods", "-A", "clippy::all", "-D", "clippy::disallowed_methods"], args].concat();
    let out = d.nagz_with("", &[&args[..], &["--message-format", "short"]].concat(), [("CARGO_HOME", home.to_str().unwrap())]);
    let lines = String::from_utf8(out.stdout).unwrap();
    let lines = lines.lines().filter_map(|l| l.strip_prefix("src/lib.rs:")?.split(':').next().map(String::from)).collect();
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    (out.status.code(), lines, err.lines().filter(|l| l.contains("wasn't checked: whether")).collect::<Vec<_>>().join("\n"))
}

const STAMP: &str =
    "use clock_shim::{Instant, SystemTime};\n\npub fn stamp() -> (Instant, SystemTime) {\n    (Instant::now(), SystemTime::now())\n}\n";

/// #138: what a crate of a registry hands on is read where cargo unpacked it.
#[test]
fn a_method_that_a_crate_of_a_registry_hands_on_is_found() {
    for lib in [
        "pub use std::time::{Instant, SystemTime};\n",
        "#[cfg(not(target_family = \"wasm\"))]\npub use std::time::*;\n#[cfg(target_family = \"wasm\")]\nmod web;\n#[cfg(target_family = \"wasm\")]\npub use web::*;\n",
    ] {
        let d = with_a_registry(lib, STAMP);
        assert_eq!(disallowed(&d, &[]), (Some(1), vec!["4".into(), "4".into()], String::new()), "{lib}");
    }
    // Of its own in the builds that have it: a glob that isn't `pub` gives others nothing.
    let own = "use std::fmt::*;\n#[cfg(feature = \"x\")]\npub struct Instant;\npub struct SystemTime;\npub mod real { pub type Instant = std::time::Instant; }\n";
    assert_eq!(disallowed(&with_a_registry(own, STAMP), &[]), (Some(0), vec![], String::new()));
    // Of its own, though a module beside it hands on std's.
    let own = "mod imp { pub use std::time::Instant; }\npub struct Instant(imp::Instant);\nimpl Instant { pub fn now() {} }\npub struct SystemTime;\nimpl SystemTime { pub fn now() {} }\n";
    assert_eq!(disallowed(&with_a_registry(own, STAMP), &[]), (Some(0), vec![], String::new()));
}

/// #109: what a macro of a crate of a registry is given is linted where cargo unpacked its source, and by the version that the lock has. A
/// cache of a run without the source, or with another version, says nothing of one with it.
#[test]
fn what_a_macro_of_a_crate_of_a_registry_is_given_is_linted() {
    let library = |rule: &str| format!("#[macro_export]\nmacro_rules! m {{ ($($t:tt)*) => {{ {rule} }}; }}\n");
    let d = with_a_registry(&library("$($t)*"), "clock_shim::m! { pub const A: u32 = 01; }\n");
    let (home, cache) = (d.0.join("home"), d.0.join("cache").display().to_string());
    let found = || {
        let args = ["-A", "clippy::all", "-D", "clippy::zero_prefixed_literal", "--cache", &cache, "--message-format", "short"];
        let out = d.nagz_with("", &args, [("CARGO_HOME", home.to_str().unwrap())]);
        (out.status.code(), String::from_utf8(out.stdout).unwrap().lines().filter(|l| l.starts_with("src/lib.rs:1:37:")).count())
    };
    let unpacked = home.join("registry/src/index.crates.io-0");
    let one = "clock-shim-0.1.0";
    std::fs::rename(unpacked.join(one), home.join(one)).unwrap();
    assert_eq!((found(), found()), ((Some(0), 0), (Some(0), 0)));
    std::fs::rename(home.join(one), unpacked.join(one)).unwrap();
    assert_eq!((found(), found()), ((Some(1), 1), (Some(1), 1)));
    unpack(&d, "0.2.0", &library(""));
    d.write("Cargo.lock", &locked("0.2.0"));
    assert_eq!(found(), (Some(0), 0));
    d.write("Cargo.lock", &locked("0.1.0"));
    assert_eq!(found(), (Some(1), 1));
}

/// #138: where nagz can't tell, the run isn't clean, and names the path.
#[test]
fn a_method_that_a_crate_may_hand_on_is_named_as_unchecked() {
    let told = |lib: Option<&str>, calls: &str| {
        let d = with_a_registry(lib.unwrap_or_default(), calls);
        if lib.is_none() {
            std::fs::remove_dir_all(d.0.join("home")).unwrap();
        }
        let (code, found, err) = disallowed(&d, &[]);
        assert_eq!(found, [""; 0], "{lib:?}");
        (code, err)
    };
    let now = "pub fn f() {\n    clock_shim::Instant::now();\n    clock_shim::Instant::now();\n}\n";
    for lib in [
        Some("pub type Instant = std::time::Instant;\n"),
        Some("#[cfg(feature = \"std\")]\npub use std::time::Instant;\n"),
        Some("cfg! { pub use std::time::Instant; }\n"),
        // Its own in one build, and std's by a glob or a macro in another.
        Some("#[cfg(feature = \"mock\")]\npub struct Instant;\n#[cfg(not(feature = \"mock\"))]\npub use std::time::*;\n"),
        Some("#[cfg(windows)]\npub struct Instant;\n#[cfg(not(windows))]\npub use std::time::*;\n"),
        Some("#[cfg(feature = \"mock\")]\npub struct Instant;\nreal! { pub use std::time::Instant; }\n"),
        None,
    ] {
        let (code, err) = told(lib, now);
        assert_eq!(code, Some(4), "{lib:?}: {err}");
        assert!(err.contains("on line 2, 3, `clock_shim::Instant::now` is the disallowed method `std::time::Instant::now`"), "{err}");
        assert_eq!(err.contains("source isn't where"), lib.is_none(), "{err}");
        // Where it is allowed, nothing is asked.
        let allowed = format!("#![allow(clippy::disallowed_methods)]\n{now}");
        assert_eq!(told(lib, &allowed), (Some(0), String::new()), "{lib:?}");
    }
    assert_eq!(told(None, "pub fn f() {\n    clock_shim::Utc::now();\n    clock_shim::Clock::new();\n}\n"), (Some(0), String::new()));
    assert_eq!(told(None, "pub fn f() {\n    clock_shim::time::sleep();\n}\n").0, Some(4));
}

/// #138: a new version of a crate may hand on what the one before had of its own, and only `Cargo.lock` says so.
#[test]
fn base_follows_a_new_version_of_a_crate_that_hands_a_method_on() {
    let own = "pub struct Instant;\nimpl Instant { pub fn now() {} }\npub struct SystemTime;\nimpl SystemTime { pub fn now() {} }\n";
    let d = with_a_registry(own, STAMP);
    unpack(&d, "0.1.1", "pub use std::time::{Instant, SystemTime};\n");
    d.write(".gitignore", "home/\n");
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "base"]);
    assert_eq!(disallowed(&d, &["--base", "main"]), (Some(0), vec![], String::new()));
    d.write("Cargo.lock", &locked("0.1.1"));
    assert_eq!(disallowed(&d, &["--base", "main"]), (Some(1), vec!["4".into(), "4".into()], String::new()));
}

/// #138: a package of a git repository is in cargo's checkout of the commit, and one that `[patch]` names is in the tree.
#[test]
fn a_method_that_a_checkout_or_a_patch_hands_on_is_found() {
    let d = with_a_registry("", STAMP);
    let source = "git+https://example.org/shim?branch=main#0123456789abcdef0123456789abcdef01234567";
    d.write("Cargo.lock", &locked("0.1.0").replace(REGISTRY, source));
    let shim = |at: &str| {
        d.write(&format!("{at}/Cargo.toml"), "[package]\nname = \"clock-shim\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
        d.write(&format!("{at}/src/lib.rs"), "pub use std::time::{Instant, SystemTime};\n");
    };
    shim("home/git/checkouts/shim-0/0123456/crates/shim");
    assert_eq!(disallowed(&d, &[]), (Some(1), vec!["4".into(), "4".into()], String::new()));
    let source = format!("source = \"{REGISTRY}\"\n");
    d.write("Cargo.lock", &locked("0.1.0").replace(&source, ""));
    shim("patched");
    let manifest = std::fs::read_to_string(d.0.join("Cargo.toml")).unwrap();
    d.write("Cargo.toml", &format!("{manifest}[patch.crates-io]\nclock-shim = {{ path = \"patched\" }}\n"));
    assert_eq!(disallowed(&d, &[]), (Some(1), vec!["4".into(), "4".into()], String::new()));
}

#[test]
fn message_format_json_is_rustcs_diagnostic_and_the_default_text_is_unchanged() {
    let d = Dir::new();
    d.write("Cargo.toml", MANIFEST);
    d.write("src/lib.rs", "pub fn f(o: Option<u8>) -> u8 {\n    let é = 1;\n    o.unwrap()\n}\n");
    let human = String::from_utf8(d.nagz(&[]).stdout).unwrap();
    assert!(human.contains("  --> src/lib.rs:3:5\n  = note: `clippy::unwrap_used`\n"), "{human}");
    assert_eq!(human, String::from_utf8(d.nagz(&["--message-format=human"]).stdout).unwrap());

    let json = String::from_utf8(d.nagz(&["--message-format", "json"]).stdout).unwrap();
    let lines: Vec<serde_json::Value> = json.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let [d] = lines.as_slice() else { panic!("one finding: {json}") };
    assert_eq!(d["code"]["code"], "clippy::unwrap_used");
    assert_eq!(d["level"], "warning");
    assert_eq!(d["rendered"].as_str().unwrap(), human.trim_end_matches('\n').to_string() + "\n");
    let span = &d["spans"][0];
    assert_eq!(
        (span["file_name"].as_str(), span["line_start"].as_u64(), span["column_start"].as_u64()),
        (Some("src/lib.rs"), Some(3), Some(5))
    );
    // "pub fn f(o: Option<u8>) -> u8 {\n" is 32 bytes, "    let é = 1;\n" 16, and 4 more to `o`.
    assert_eq!(span["byte_start"], 32 + 16 + 4);
    assert_eq!(span["is_primary"], true);
}

#[test]
fn message_format_short_and_unknown_values() {
    let d = Dir::new();
    d.write("Cargo.toml", MANIFEST);
    d.write("src/lib.rs", "pub fn f(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n");
    let short = String::from_utf8(d.nagz(&["--message-format=short"]).stdout).unwrap();
    assert_eq!(short.lines().collect::<Vec<_>>().len(), 1, "{short}");
    assert!(short.starts_with("src/lib.rs:2:5: warning: "), "{short}");
    assert_eq!(d.nagz(&["--message-format=xml"]).status.code(), Some(2));
    assert_eq!(d.nagz(&["--message-format=json", "--doc-links"]).status.code(), Some(2));
}

/// A crate with three things to fix, in a repository, and one that `--fix` can't.
fn to_fix() -> Dir {
    let d = Dir::new();
    d.write(
        "Cargo.toml",
        "[package]\nname = \"p\"\nedition = \"2024\"\n[lints.clippy]\nneedless_return = \"warn\"\nneedless_else = \"warn\"\n",
    );
    d.write(
        "src/lib.rs",
        "pub mod a;\npub fn f(a: bool) -> u8 {\n    if a {\n        return 1;\n    } else {\n        return 2;\n    }\n}\n",
    );
    d.write("src/a.rs", "pub fn f(a: bool) {\n    if a { g() } else {}\n}\nfn g() {}\n");
    d.git(&["init", "-q"]);
    d.git(&["add", "."]);
    d.git(&["commit", "-qm", "a"]);
    d
}

const FIX: [&str; 3] = ["--fix", "--preview", "all"];

#[test]
fn fix_writes_the_edits_and_reports_what_is_left() {
    let d = to_fix();
    let out = d.nagz(&FIX);
    let (found, err) = (String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap());
    assert_eq!((out.status.code(), found.as_str()), (Some(0), ""), "{err}");
    assert!(err.contains("fixed src/a.rs (1 fix)\nfixed src/lib.rs (2 fixes)\n"), "{err}");
    let read = |path: &str| std::fs::read_to_string(d.0.join(path)).unwrap();
    assert_eq!(read("src/lib.rs"), "pub mod a;\npub fn f(a: bool) -> u8 {\n    if a {\n        1\n    } else {\n        2\n    }\n}\n");
    assert_eq!(read("src/a.rs"), "pub fn f(a: bool) {\n    if a { g() } \n}\nfn g() {}\n");
}

#[test]
fn fix_refuses_a_tree_that_git_could_not_give_back() {
    let d = to_fix();
    d.write("src/new.rs", "");
    let before = std::fs::read_to_string(d.0.join("src/lib.rs")).unwrap();
    let out = d.nagz(&FIX);
    let err = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert!(err.contains("--allow-dirty") && err.contains("src/new.rs"), "{err}");
    assert_eq!(std::fs::read_to_string(d.0.join("src/lib.rs")).unwrap(), before);
    assert_eq!(d.nagz(&[&FIX[..], &["--allow-no-vcs"]].concat()).status.code(), Some(2), "git has it, and it is dirty");
    assert_eq!(d.nagz(&[&FIX[..], &["--allow-dirty"]].concat()).status.code(), Some(0));
    assert_ne!(std::fs::read_to_string(d.0.join("src/lib.rs")).unwrap(), before);
}

/// `status.showUntrackedFiles` hides a file that git has no copy of.
#[test]
fn fix_refuses_an_untracked_file_that_git_is_told_to_hide() {
    let d = to_fix();
    d.git(&["config", "status.showUntrackedFiles", "no"]);
    d.write("src/new.rs", "");
    let out = d.nagz(&FIX);
    let err = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert!(err.contains("src/new.rs"), "{err}");
}

/// Git says nothing of a directory that it ignores, and has no copy of it.
#[test]
fn fix_refuses_a_crate_that_git_ignores() {
    let d = to_fix();
    d.write(".gitignore", "gen\n");
    d.git(&["add", "."]);
    d.git(&["commit", "-qm", "b"]);
    d.write("gen/Cargo.toml", "[package]\nname = \"g\"\n[lints.clippy]\nneedless_return = \"warn\"\n");
    d.write("gen/src/lib.rs", "pub fn a() -> u8 { return 1; }\n");
    let read = || std::fs::read_to_string(d.0.join("gen/src/lib.rs")).unwrap();
    let out = d.nagz_in("gen", None, &FIX);
    let err = String::from_utf8(out.stderr).unwrap();
    assert_eq!((out.status.code(), read().as_str()), (Some(2), "pub fn a() -> u8 { return 1; }\n"), "{err}");
    assert!(err.contains("--allow-no-vcs"), "{err}");
    assert_eq!(d.nagz_in("gen", None, &[&FIX[..], &["--allow-no-vcs"]].concat()).status.code(), Some(0));
    assert_eq!(read(), "pub fn a() -> u8 { 1}\n");
    // What isn't ignored is fixed as before.
    assert_eq!(d.nagz(&FIX).status.code(), Some(0));
}

/// `diff.ignoreSubmodules` hides a change in one.
#[test]
fn fix_refuses_a_change_in_a_submodule_that_git_is_told_to_hide() {
    let (d, sub) = (to_fix(), to_fix());
    let from = sub.0.to_str().unwrap();
    d.git(&["-c", "protocol.file.allow=always", "submodule", "--quiet", "add", from, "sub"]);
    d.git(&["commit", "-qm", "b"]);
    d.git(&["config", "diff.ignoreSubmodules", "all"]);
    d.write("sub/src/a.rs", "fn changed() {}\n");
    let out = d.nagz(&FIX);
    let err = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert!(err.contains("\n  sub"), "{err}");
}

#[test]
fn fix_keeps_a_byte_order_mark() {
    let d = to_fix();
    d.write("src/a.rs", "\u{feff}pub fn a() -> u8 { return 1; }\n");
    let out = d.nagz(&[&FIX[..], &["--allow-dirty"]].concat());
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(std::fs::read_to_string(d.0.join("src/a.rs")).unwrap(), "\u{feff}pub fn a() -> u8 { 1}\n");
}

/// The edits for the second path are to the text before the first was written.
#[cfg(unix)]
#[test]
fn fix_edits_a_file_that_two_paths_lead_to_once() {
    let text = "pub fn a() -> u8 { return 1; }\npub const X: [u8; 9] = [10, 11, 12u8, 13, 14, 15, 16, 17, 18];\n";
    let fixed = "pub fn a() -> u8 { 1}\npub const X: [u8; 9] = [10, 11, 12_u8, 13, 14, 15, 16, 17, 18];\n";
    for hard in [false, true] {
        let d = Dir::new();
        let levels = "needless_return = \"warn\"\nunseparated_literal_suffix = \"warn\"\n";
        d.write("Cargo.toml", &format!("[package]\nname = \"p\"\nedition = \"2024\"\n[lints.clippy]\n{levels}"));
        d.write("src/lib.rs", "pub mod a;\npub mod b;\n");
        d.write("src/a.rs", text);
        let (a, b) = (d.0.join("src/a.rs"), d.0.join("src/b.rs"));
        if hard {
            std::fs::hard_link(&a, &b).unwrap();
        } else {
            std::os::unix::fs::symlink("a.rs", &b).unwrap();
        }
        d.git(&["init", "-q"]);
        let out = d.nagz(&["--fix", "--preview", "all", "--allow-dirty"]);
        let err = String::from_utf8(out.stderr).unwrap();
        assert_eq!((out.status.code(), std::fs::read_to_string(&a).unwrap().as_str()), (Some(0), fixed), "hard: {hard}: {err}");
    }
}

/// The hashes that clippy counts for this string are too few (`r####"a""# "####` as `r#"a""# "#`).
#[test]
fn fix_leaves_out_an_edit_that_would_not_parse_and_says_so() {
    let d = Dir::new();
    d.write("Cargo.toml", "[package]\nname = \"p\"\n[lints.clippy]\nneedless_raw_string_hashes = \"warn\"\n");
    d.write("src/lib.rs", "pub const A: &str = r####\"a\"\"# \"####;\npub const B: &str = r##\"a\"b\"##;\n");
    d.git(&["init", "-q"]);
    let out = d.nagz(&["--fix", "--preview", "all", "--allow-dirty"]);
    let err = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(4), "{err}");
    assert!(err.contains("error: src/lib.rs wasn't fixed: it wouldn't parse after an edit that clippy suggests (1)"), "{err}");
    let text = std::fs::read_to_string(d.0.join("src/lib.rs")).unwrap();
    assert_eq!(text, "pub const A: &str = r####\"a\"\"# \"####;\npub const B: &str = r#\"a\"b\"#;\n");
}

#[test]
fn fix_goes_with_the_lints_alone() {
    let d = to_fix();
    for args in [&["--fix", "--doc-links"][..], &["--allow-dirty"], &["--allow-no-vcs"]] {
        assert_eq!(d.nagz(args).status.code(), Some(2), "{args:?}");
    }
}

/// What was there before the change stays, in the changed file and in others.
#[test]
fn fix_with_a_base_fixes_what_the_change_adds() {
    let d = to_fix();
    let read = |path: &str| std::fs::read_to_string(d.0.join(path)).unwrap();
    let (lib, a) = (read("src/lib.rs"), read("src/a.rs"));
    d.write("src/lib.rs", &format!("{lib}pub fn g(a: bool) -> u8 {{\n    if a {{ return 3; }} else {{}}\n    return 4;\n}}\n"));
    let changed = read("src/lib.rs");
    let args = [&FIX[..], &["--base", "HEAD"]].concat();
    let out = d.nagz(&args);
    let err = String::from_utf8(out.stderr).unwrap();
    assert_eq!((out.status.code(), read("src/lib.rs")), (Some(2), changed), "{err}");
    assert!(err.contains("--allow-dirty"), "{err}");
    let out = d.nagz(&[&args[..], &["--allow-dirty"]].concat());
    let (found, err) = (String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap());
    assert_eq!((out.status.code(), found.as_str()), (Some(0), ""), "{err}");
    assert!(err.contains("fixed src/lib.rs (2 fixes)\n") && err.contains(" added=0 "), "{err}");
    assert_eq!(read("src/lib.rs"), format!("{lib}pub fn g(a: bool) -> u8 {{\n    if a {{ return 3; }} \n    4\n}}\n"));
    assert_eq!(read("src/a.rs"), a);
}

/// A level that the change sets reaches files that it leaves as they are.
#[test]
fn fix_with_a_base_fixes_a_file_that_the_change_reaches() {
    let d = to_fix();
    let manifest = std::fs::read_to_string(d.0.join("Cargo.toml")).unwrap();
    d.write("Cargo.toml", &manifest.replace("needless_else = \"warn\"", "needless_else = \"allow\""));
    d.git(&["commit", "-qam", "b"]);
    d.write("Cargo.toml", &manifest);
    let out = d.nagz(&[&FIX[..], &["--base", "HEAD", "--allow-dirty"]].concat());
    let err = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(0), "{err}");
    let fixed: Vec<&str> = err.lines().filter(|l| l.starts_with("fixed")).collect();
    assert_eq!(fixed, ["fixed src/a.rs (1 fix)"], "{err}");
}

#[test]
fn fix_with_a_base_says_what_would_not_parse() {
    let d = to_fix();
    d.write("Cargo.toml", "[package]\nname = \"p\"\n[lints.clippy]\nneedless_raw_string_hashes = \"warn\"\n");
    d.git(&["commit", "-qam", "b"]);
    d.write("src/a.rs", "pub const A: &str = r####\"a\"\"# \"####;\n");
    let out = d.nagz(&[&FIX[..], &["--base", "HEAD", "--allow-dirty"]].concat());
    let err = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(4), "{err}");
    assert!(err.contains("error: src/a.rs wasn't fixed: it wouldn't parse"), "{err}");
}

/// All that a file has counts as added when the base's wasn't checked, so none of it is fixed. The same goes for the files of a manifest.
#[test]
fn fix_with_a_base_leaves_what_the_base_does_not_tell() {
    for (path, broken) in [("src/a.rs", &b"// \xff\n"[..]), ("Cargo.toml", b"[package\n")] {
        let d = to_fix();
        let good = std::fs::read(d.0.join(path)).unwrap();
        std::fs::write(d.0.join(path), broken).unwrap();
        d.git(&["commit", "-qam", "b"]);
        std::fs::write(d.0.join(path), good).unwrap();
        let before = std::fs::read_to_string(d.0.join("src/a.rs")).unwrap();
        let out = d.nagz(&[&FIX[..], &["--base", "HEAD", "--allow-dirty"]].concat());
        let err = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(4), "{path}: {err}");
        assert!(err.contains(&format!("error: {path} wasn't checked at the base")) && !err.contains("fixed "), "{path}: {err}");
        assert_eq!(std::fs::read_to_string(d.0.join("src/a.rs")).unwrap(), before, "{path}");
    }
}

/// Code that the flags leave out isn't linted, so it isn't fixed either.
#[test]
fn fix_with_cargo_s_flags_fixes_what_they_compile() {
    let [on, off] = ["", "not"].map(|not| {
        let is = if not.is_empty() { "feature = \"x\"" } else { "not(feature = \"x\")" };
        format!("#[cfg({is})]\npub fn a() -> u8 {{ return 1; }}\n")
    });
    let fixed = |text: &str| text.replace("return 1; ", "1");
    let crate_of = || {
        let d = to_fix();
        d.write(
            "Cargo.toml",
            "[package]\nname = \"p\"\nedition = \"2024\"\n[features]\nx = []\n[lints.clippy]\nneedless_return = \"warn\"\n",
        );
        d.write("src/lib.rs", &format!("{on}{off}"));
        d.write("src/a.rs", "");
        d.write("set.toml", "with = \"--features x\"\nwithout = \"--lib\"\n");
        d.git(&["add", "."]);
        d.git(&["commit", "-qm", "b"]);
        d
    };
    let set = |d: &Dir| d.0.join("set.toml").to_str().unwrap().to_string();
    for (args, expected) in [
        (vec!["--features".to_string(), "x".into()], format!("{}{off}", fixed(&on))),
        (vec!["--lib".into()], format!("{on}{}", fixed(&off))),
        (vec!["--config-set".into()], format!("{}{}", fixed(&on), fixed(&off))),
    ] {
        let d = crate_of();
        let mut all: Vec<String> = FIX.iter().map(ToString::to_string).chain(args).collect();
        if all.last().is_some_and(|a| a == "--config-set") {
            all.push(set(&d));
        }
        let out = d.nagz(&all.iter().map(String::as_str).collect::<Vec<_>>());
        let err = String::from_utf8(out.stderr).unwrap();
        assert_eq!((out.status.code(), std::fs::read_to_string(d.0.join("src/lib.rs")).unwrap()), (Some(0), expected), "{all:?}: {err}");
    }
}

/// What was written before a run fails is said, as it stays.
#[test]
fn fixes_come_with_the_error_of_a_later_run() {
    let d = to_fix();
    let mut runs = 0;
    let (left, fixes) = nagz::fix(&d.0, || {
        runs += 1;
        let mut config = nagz::Config::default();
        config.preview("all").unwrap();
        if runs == 1 { Ok(nagz::lint_tree(&d.0, &config, &mut nagz::Cache::default(), 1)) } else { Err("no") }
    });
    assert_eq!(left.err(), Some("no"));
    assert_eq!(fixes.fixed.into_iter().collect::<Vec<_>>(), [("src/a.rs".to_string(), 1), ("src/lib.rs".to_string(), 2)]);
}

#[test]
fn a_suggestion_is_a_help_line_and_a_child_in_json() {
    let d = to_fix();
    let text = String::from_utf8(d.nagz(&["--preview", "all"]).stdout).unwrap();
    assert!(text.contains("  = note: `clippy::needless_else`\n  = help: you can remove it\n"), "{text}");
    let json = String::from_utf8(d.nagz(&JSON).stdout).unwrap();
    let lines: Vec<serde_json::Value> = json.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let child = &lines.iter().find(|l| l["code"]["code"] == "clippy::needless_return").expect("a finding")["children"][0];
    assert_eq!((child["level"].as_str(), child["message"].as_str()), (Some("help"), Some("remove `return`")));
    let span = &child["spans"][0];
    assert_eq!((span["suggested_replacement"].as_str(), span["suggestion_applicability"].as_str()), (Some("1"), Some("MachineApplicable")));
    let place = ["line_start", "column_start", "line_end", "column_end"].map(|k| span[k].as_u64().unwrap());
    assert_eq!(place, [4, 9, 4, 17]);
    assert_eq!(span["text"][0], serde_json::json!({ "text": "        return 1;", "highlight_start": 9, "highlight_end": 17 }));
}

/// What a change deprecates is a finding in the files that use it, changed or not.
#[test]
fn a_change_that_deprecates_an_item_has_its_uses() {
    let d = Dir::new();
    d.write("Cargo.toml", &format!("{PACKAGE}[lints.rust]\ndeprecated = \"deny\"\n"));
    d.write("src/lib.rs", "pub mod a;\npub mod b;\n");
    d.write("src/a.rs", "pub fn f() {}\n");
    d.write("src/b.rs", "pub fn g() {\n    crate::a::f();\n}\n");
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "base"]);
    assert_eq!(read(&d.nagz(&[])).0, Vec::<String>::new());
    d.write("src/a.rs", "#[deprecated]\npub fn f() {}\n");
    for args in [&[][..], &["--base", "main"]] {
        assert_eq!(read(&d.nagz(args)).0, ["error deprecated src/b.rs:2"], "{args:?}");
    }
}

/// What a change takes the last use of is a finding in the file that imports it, changed or not.
#[test]
fn a_change_that_drops_the_last_use_of_an_import_has_it() {
    let d = Dir::new();
    d.write("Cargo.toml", &format!("{PACKAGE}[lints.rust]\nunused_imports = \"deny\"\n"));
    d.write("src/lib.rs", "mod a;\nuse std::path::Path;\n");
    d.write("src/a.rs", "pub fn f(_: &super::Path) {}\n");
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "base"]);
    assert_eq!(read(&d.nagz(&[])).0, Vec::<String>::new());
    d.write("src/a.rs", "pub fn f() {}\n");
    for args in [&[][..], &["--base", "main"]] {
        assert_eq!(read(&d.nagz(args)).0, ["error unused_imports src/lib.rs:2"], "{args:?}");
    }
}

/// What a change takes the last use of is a finding where it is defined, changed or not.
#[test]
fn a_change_that_drops_the_last_use_of_an_item_has_it() {
    let d = Dir::new();
    d.write("Cargo.toml", &format!("{PACKAGE}[lints.rust]\ndead_code = \"deny\"\nunused_macros = \"deny\"\n"));
    d.write("src/lib.rs", "macro_rules! m { () => {}; }\nmod a;\nfn f() {}\n");
    d.write("src/a.rs", "m!();\npub fn g() { super::f(); }\n");
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "base"]);
    assert_eq!(read(&d.nagz(&[])).0, Vec::<String>::new());
    d.write("src/a.rs", "pub fn g() {}\n");
    for args in [&[][..], &["--base", "main"]] {
        assert_eq!(read(&d.nagz(args)).0, ["error dead_code src/lib.rs:3", "error unused_macros src/lib.rs:1"], "{args:?}");
    }
}

/// What a build script or a manifest no longer declares is new in every file of the package, changed or not.
#[test]
fn a_change_to_what_a_package_declares_has_the_names_that_it_drops() {
    let script = |name: &str| format!("fn main() {{\n    println!(\"cargo::rustc-check-cfg=cfg({name})\");\n}}\n");
    let listed = |name: &str| format!("{PACKAGE}[lints.rust]\nunexpected_cfgs = {{ level = \"deny\", check-cfg = [\"cfg({name})\"] }}\n");
    let deny = format!("{PACKAGE}[lints.rust]\nunexpected_cfgs = \"deny\"\n");
    for (manifest, path, before, after) in [
        (deny.as_str(), "build.rs", script("has_x"), script("has_y")),
        ("", "Cargo.toml", listed("has_x"), listed("has_y")),
        ("", "Cargo.toml", format!("{deny}[features]\nx = []\n"), deny.clone()),
    ] {
        let d = Dir::new();
        d.write("Cargo.toml", manifest);
        d.write("src/lib.rs", if after == deny { "#[cfg(feature = \"x\")]\npub fn f() {}\n" } else { "#[cfg(has_x)]\npub fn f() {}\n" });
        d.write(path, &before);
        d.git(&["init", "-q", "-b", "main"]);
        d.git(&["add", "-A"]);
        d.git(&["commit", "-q", "-m", "base"]);
        assert_eq!(read(&d.nagz(&[])).0, Vec::<String>::new(), "{before}");
        d.write(path, &after);
        for args in [&[][..], &["--base", "main"]] {
            assert_eq!(read(&d.nagz(args)).0, ["error unexpected_cfgs src/lib.rs:1"], "{after} {args:?}");
        }
    }
}

/// A `#![cfg]` at the top of a module's file has the level of the `mod` that loads it, and not one that the file sets beside it. The crate's
/// root has no such place around it.
#[test]
fn an_attribute_of_a_file_has_the_level_of_what_loads_it() {
    let manifest = format!("{PACKAGE}[lints.rust]\nunexpected_cfgs = \"deny\"\n");
    let file = "#![allow(unexpected_cfgs)]\n#![cfg(not(has_x))]\n#[cfg(has_y)]\nfn f() {}\n";
    let of = |lib: &str, want: &[&str]| {
        same_as_clippy(&[("Cargo.toml", &manifest), ("src/lib.rs", lib), ("src/m.rs", file)], &[], want, !want.is_empty());
    };
    of("mod m;\n", &["error unexpected_cfgs src/m.rs:2"]);
    of("#![allow(unexpected_cfgs)]\nmod m;\n", &[]);
    same_as_clippy(&[("Cargo.toml", &manifest), ("src/lib.rs", file)], &[], &[], false);
}
