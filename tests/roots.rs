//! The built binary: the ways to write the root it is given, what is test code by where it is, and what it says of a
//! file that it can't check.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

/// A directory under `CARGO_TARGET_TMPDIR`, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static N: AtomicU32 = AtomicU32::new(0);
        let name = format!("nagz-test-roots-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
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

    /// `nagz <args>`, run in the directory `cwd` of this one.
    fn nagz(&self, cwd: &str, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_nagz"))
            .args(["--preview", "all"])
            .args(args)
            .current_dir(self.0.join(cwd))
            .env_remove("CLIPPY_CONF_DIR")
            .output()
            .expect("nagz runs")
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Where the findings are, sorted.
fn places(out: &Output) -> Vec<String> {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut places: Vec<String> = stdout.lines().filter_map(|l| l.trim().strip_prefix("--> ")).map(str::to_string).collect();
    places.sort();
    places
}

const UNWRAP: &str = "pub fn f(o: Option<u8>) -> u8 { o.unwrap() }\n";

/// A package whose findings take its module tree, its library's root and the allows above its files.
fn package(d: &Dir, at: &str) {
    let write = |rel: &str, text: &str| d.write(&format!("{at}/{rel}"), text);
    write(
        "Cargo.toml",
        "[package]\nname = \"a\"\nedition = \"2024\"\n[lib]\npath = \"src/entry.rs\"\n[lints.clippy]\nunwrap_used = \"warn\"\n",
    );
    write(
        "src/entry.rs",
        "#[allow(clippy::unwrap_used)]\npub mod quiet;\npub mod loud;\n#[path = \"../shared/./x.rs\"]\npub mod x;\npub use x::*;\n",
    );
    write("src/quiet.rs", UNWRAP);
    write("src/loud.rs", &format!("{UNWRAP}pub unsafe fn g() {{}}\n"));
    write("shared/x.rs", "pub unsafe fn h() {}\n");
}

const FOUND: [&str; 3] = ["shared/x.rs:1:1", "src/loud.rs:1:33", "src/loud.rs:2:1"];

#[test]
fn a_root_is_the_same_however_it_is_written() {
    let d = Dir::new();
    package(&d, "pkg");
    d.write("z/inner/deep/x", "");
    d.write("pkg/shared/in/x", "");
    let absolute = d.0.join("z/../pkg");
    let absolute = absolute.to_str().expect("UTF-8");
    for (cwd, root) in [
        (".", "pkg"),
        (".", "./pkg/"),
        (".", "z/../pkg"),
        (".", "pkg/shared/.."),
        ("pkg", "."),
        ("pkg/shared", ".."),
        ("pkg/shared/in", "../.."),
        ("z/inner/deep", "../../../pkg"),
        ("z/inner/deep", "../../../z/../pkg"),
        (".", absolute),
    ] {
        let out = d.nagz(cwd, &[root]);
        assert_eq!(places(&out), FOUND, "nagz {root} in {cwd}");
        assert_eq!(out.status.code(), Some(0));
    }
}

#[cfg(unix)]
#[test]
fn a_climb_out_of_a_symlink_is_the_system_s() {
    let d = Dir::new();
    package(&d, "far/pkg");
    d.write("far/pkg/shared/in/x", "");
    // `near/..` is far/pkg/shared, and not this directory.
    std::os::unix::fs::symlink("far/pkg/shared/in", d.0.join("near")).expect("a symlink");
    for root in ["near/../..", "./near/../../../pkg"] {
        assert_eq!(places(&d.nagz(".", &[root])), FOUND, "{root}");
    }
}

/// As clippy 1.100.1 has it (2026-12-23): the allow above `x` holds, and `twice.rs` is loaded twice.
#[test]
fn a_path_out_of_the_root_and_back_is_the_file_in_it() {
    let d = Dir::new();
    d.write("pkg/Cargo.toml", "[package]\nname = \"pkg\"\nedition = \"2024\"\n");
    let lib = "#[allow(clippy::needless_return)]\n#[path = \"../../pkg/src/x.rs\"]\npub mod x;\n\
               #[path = \"twice.rs\"]\npub mod a;\n#[path = \"../../pkg/src/twice.rs\"]\npub mod b;\n";
    d.write("pkg/src/lib.rs", lib);
    d.write("pkg/src/x.rs", "pub fn f() -> u8 {\n    return 1;\n}\n");
    d.write("pkg/src/twice.rs", "pub fn g() -> u8 {\n    1\n}\n");
    let out = d.nagz(".", &["pkg"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(places(&out), ["src/lib.rs:4:1"], "{stdout}");
    assert!(stdout.contains("clippy::duplicate_mod"), "{stdout}");
}

#[test]
fn a_base_s_root_is_the_same_however_it_is_written() {
    let d = Dir::new();
    package(&d, "pkg");
    d.write("pkg/shared/in/x", "");
    d.write("z/x", "");
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "base"]);
    let more = "pub fn more(o: Option<u8>) -> u8 { o.unwrap() }\npub unsafe fn n() {}\n";
    d.write("pkg/src/quiet.rs", &format!("{UNWRAP}{more}"));
    d.write("pkg/src/loud.rs", &format!("{UNWRAP}pub unsafe fn g() {{}}\n{more}"));
    let absolute = d.0.join("z/../pkg");
    let absolute = absolute.to_str().expect("UTF-8");
    for (cwd, root) in [(".", "pkg"), (".", "z/../pkg"), ("pkg", "."), ("pkg/shared/in", "../.."), ("z", "../pkg"), (".", absolute)] {
        let out = d.nagz(cwd, &[root, "--base", "main"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{stderr}");
        assert_eq!(places(&out), ["src/loud.rs:3:36", "src/loud.rs:4:1", "src/quiet.rs:3:1"], "nagz {root} in {cwd}: {stderr}");
    }
}

#[cfg(unix)]
#[test]
fn a_base_s_symlinks_lead_where_the_tree_s_do() {
    let d = Dir::new();
    d.write("Cargo.toml", "[package]\nname = \"a\"\nedition = \"2024\"\n");
    d.write("src/lib.rs", "#[path = \"../link/../y.rs\"]\npub mod y;\n");
    d.write("other/in/x", "");
    d.write("other/y.rs", "pub unsafe fn f() {}\n");
    std::os::unix::fs::symlink("other/in", d.0.join("link")).expect("a symlink");
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "base"]);
    d.write("other/y.rs", "\npub unsafe fn f() {}\npub unsafe fn g() {}\n");
    assert_eq!(places(&d.nagz(".", &["."])), ["other/y.rs:2:1", "other/y.rs:3:1"]);
    // `f` is the base's: without the link, the base would have no such module.
    assert_eq!(places(&d.nagz(".", &[".", "--base", "main"])), ["other/y.rs:3:1"]);
}

/// A package with an `async fn` that a module uses as a value; a macro loads the module by the name it is given.
fn package_with_mods(d: &Dir) {
    d.write("Cargo.toml", "[package]\nname = \"a\"\nedition = \"2024\"\n[lints.clippy]\nunused_async = \"warn\"\n");
    d.write("src/a.rs", "");
    d.write("src/lib.rs", "macro_rules! mods { ($($n:ident)*) => { $(mod $n;)* } }\nmods!(a rt);\npub async fn f() {}\n");
}

const USES_F: &str = "pub fn h() { let _ = crate::f; }\n";

#[cfg(unix)]
#[test]
fn a_module_that_a_macro_loads_from_a_directory_that_is_not_listed_is_not_forgotten() {
    for (file, link) in [("src/target/mod.rs", None), ("shared/rt/mod.rs", Some("../shared/rt")), ("shared/x.md", Some("../shared"))] {
        let d = Dir::new();
        package_with_mods(&d);
        d.write(file, USES_F);
        if let Some(to) = link {
            std::os::unix::fs::symlink(to, d.0.join("src/rt")).expect("a symlink");
        }
        // The last has no Rust file.
        let want: &[&str] = if Path::new(file).extension().is_some_and(|e| e == "md") { &["src/lib.rs:3:1"] } else { &[] };
        assert_eq!(places(&d.nagz(".", &["."])), want, "{file}");
    }
}

#[test]
fn a_module_that_git_ignores_is_not_forgotten() {
    let d = Dir::new();
    d.write(".gitignore", "rt.rs\n");
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "base"]);
    package_with_mods(&d);
    assert_eq!(places(&d.nagz(".", &[".", "--base", "main"])), ["src/lib.rs:3:1"]);
    d.write("src/rt.rs", USES_F);
    assert_eq!(places(&d.nagz(".", &[".", "--base", "main"])), [""; 0]);
}

/// Git lists neither a directory that it ignores nor a link: the disk has them.
#[cfg(unix)]
#[test]
fn a_directory_or_a_link_that_git_ignores_is_not_forgotten() {
    let cases = [
        ("src/target/mod.rs", None),
        ("shared/rt/mod.rs", Some(("src/rt", "../shared/rt"))),
        ("shared/r.rs", Some(("src/rt.rs", "../shared/r.rs"))),
    ];
    for (file, link) in cases {
        let d = Dir::new();
        d.write(".gitignore", "target/\n/src/rt\n/src/rt.rs\n");
        d.git(&["init", "-q", "-b", "main"]);
        d.git(&["add", "-A"]);
        d.git(&["commit", "-q", "-m", "base"]);
        package_with_mods(&d);
        assert_eq!(places(&d.nagz(".", &[".", "--base", "main"])), ["src/lib.rs:3:1"], "{file}");
        d.write(file, USES_F);
        if let Some((at, to)) = link {
            std::os::unix::fs::symlink(to, d.0.join(at)).expect("a symlink");
        }
        for args in [&["."][..], &[".", "--base", "main"]] {
            assert_eq!(places(&d.nagz(".", args)), [""; 0], "{file} {args:?}");
        }
    }
}

/// A link that git ignores is a module's only when a Rust file is behind it, inside the tree or not listed.
#[cfg(unix)]
#[test]
fn an_ignored_link_to_a_directory_without_rust_files_hides_nothing() {
    for (file, places_at) in [("docs/a.md", &["src/lib.rs:3:1"][..]), ("docs/deep/a.rs", &[])] {
        let d = Dir::new();
        d.write(".gitignore", "/src/docs\n");
        d.git(&["init", "-q", "-b", "main"]);
        d.git(&["add", "-A"]);
        d.git(&["commit", "-q", "-m", "base"]);
        package_with_mods(&d);
        d.write(file, "");
        std::os::unix::fs::symlink("../docs", d.0.join("src/docs")).expect("a symlink");
        for args in [&["."][..], &[".", "--base", "main"]] {
            assert_eq!(places(&d.nagz(".", args)), places_at, "{file} {args:?}");
        }
    }
}

/// Clippy 0.1.100 gives these places (2026-12-20): what is an integration test to it is in a `tests` directory of the
/// workspace's root, and not of a member's.
#[test]
fn test_code_is_what_clippy_takes_for_it() {
    let d = Dir::new();
    let member = |name: &str| format!("[package]\nname = \"{name}\"\nedition = \"2024\"\n");
    let lints = "[workspace.lints.clippy]\nunwrap_used = \"warn\"\n";
    d.write(
        "Cargo.toml",
        &format!(
            "{}[[test]]\nname = \"else\"\npath = \"x/else.rs\"\n[lints]\nworkspace = true\n[workspace]\nmembers = [\"m\"]\n{lints}",
            member("a")
        ),
    );
    d.write("m/Cargo.toml", &format!("{}[lints]\nworkspace = true\n", member("m")));
    d.write("clippy.toml", "allow-unwrap-in-tests = true\n");
    let with_test = format!("{UNWRAP}#[test]\nfn t() {{ Some(1u8).unwrap(); }}\n");
    d.write("src/lib.rs", &format!("mod tests;\n#[cfg(test)]\nmod gated;\n#[cfg(all(test, unix))]\nmod partly;\n{UNWRAP}"));
    for file in
        ["src/tests.rs", "src/gated.rs", "src/partly.rs", "tests/it.rs", "x/else.rs", "benches/b.rs", "m/src/lib.rs", "m/tests/it.rs"]
    {
        if file != "src/lib.rs" {
            d.write(file, &with_test);
        }
    }
    let want = ["benches/b.rs", "m/src/lib.rs", "m/tests/it.rs", "src/lib.rs:6", "src/partly.rs", "src/tests.rs", "x/else.rs"];
    let want = want.map(|p| if p.contains(':') { format!("{p}:33") } else { format!("{p}:1:33") });
    assert_eq!(places(&d.nagz(".", &["."])), want);
}

#[test]
fn a_file_that_nests_too_deep_is_not_checked_and_the_run_says_so() {
    let d = Dir::new();
    d.write("Cargo.toml", "[package]\nname = \"a\"\nedition = \"2024\"\n[lints.clippy]\nunwrap_used = \"warn\"\n");
    d.write("src/lib.rs", &format!("mod deep;\n{UNWRAP}"));
    for text in [format!("fn f() {{ {}x; }}\n", "!".repeat(70_000)), format!("fn f() {{ id!({}x); }}\n", "!".repeat(70_000))] {
        d.write("src/deep.rs", &text);
        // The second run has the cache of the first.
        for _ in 0..2 {
            let out = d.nagz(".", &[".", "--cache", "cache"]);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(4), "{stderr}");
            assert!(stderr.contains("error: src/deep.rs wasn't checked"), "{stderr}");
            // The others are.
            assert_eq!(places(&out), ["src/lib.rs:2:33"]);
        }
    }
    // Nor one that isn't text.
    std::fs::write(d.0.join("src/deep.rs"), b"// \xff\npub fn f() {}\n").expect("a file");
    let out = d.nagz(".", &["."]);
    assert_eq!(out.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&out.stderr).contains("error: src/deep.rs wasn't checked: it can't be read as UTF-8"));
    // One that no crate loads, such as a test's data, is only named.
    d.write("src/deep.rs", "");
    d.write("tests/data/x.rs", "");
    std::fs::write(d.0.join("tests/data/x.rs"), b"// \xff\n").expect("a file");
    let out = d.nagz(".", &["."]);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("note: tests/data/x.rs wasn't checked: it can't be read or nests too deep, and no crate is seen to use it")
    );
    std::fs::write(d.0.join("src/deep.rs"), b"// \xff\npub fn f() {}\n").expect("a file");
    d.write("src/lib.rs", "#![deny(clippy::unwrap_used)]\nmod deep;\npub fn f(o: Option<u8>) -> u8 { o.unwrap() }\n");
    assert_eq!(d.nagz(".", &["."]).status.code(), Some(1));
}

/// The cache can't hold the outline of such a file, and each run answers for all of it all the same.
#[test]
fn a_file_whose_items_nest_deeper_than_the_cache_holds_is_checked_whole() {
    let d = Dir::new();
    d.write(
        "Cargo.toml",
        "[package]\nname = \"a\"\nedition = \"2024\"\n[lints.clippy]\nunwrap_used = \"warn\"\nmodule_inception = \"allow\"\n",
    );
    d.write("src/lib.rs", "pub mod deep;\npub mod other;\n");
    d.write("src/other.rs", "pub unsafe fn f() {}\n");
    let nested = |opens: &str, inside: &str, times: usize| format!("{}\n{inside}\n{}\n", opens.repeat(times), "}".repeat(times));
    for (text, in_it) in [
        (nested("pub mod a { ", "pub unsafe fn f() {}", 33), Some("src/deep.rs:2:1")),
        (nested("pub mod a { ", "pub unsafe fn f() {}", 100), Some("src/deep.rs:2:1")),
        // Nothing outside of a body can name what is in it.
        (nested("pub fn f() { ", "pub unsafe fn g() {}", 17), None),
        (nested("pub fn f() { ", "impl crate::deep::S { pub unsafe fn g() {} }", 50), Some("src/deep.rs:2:23")),
    ] {
        d.write("src/deep.rs", &format!("{text}pub struct S;\npub unsafe fn h() {{}}\n{UNWRAP}"));
        let want: Vec<&str> = in_it.into_iter().chain(["src/deep.rs:5:1", "src/deep.rs:6:33", "src/other.rs:1:1"]).collect();
        // The second run has the cache of the first.
        for _ in 0..2 {
            let out = d.nagz(".", &[".", "--cache", "cache"]);
            assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
            assert_eq!(places(&out), want, "{}", String::from_utf8_lossy(&out.stdout));
        }
    }
}

#[test]
fn a_base_with_a_file_that_nests_too_deep_says_so() {
    let d = Dir::new();
    d.write("Cargo.toml", "[package]\nname = \"a\"\nedition = \"2024\"\n");
    d.write("src/lib.rs", "pub fn f() {}\n");
    d.git(&["init", "-q", "-b", "main"]);
    d.git(&["add", "-A"]);
    d.git(&["commit", "-q", "-m", "base"]);
    d.write("src/lib.rs", &format!("pub fn f() {{ {}x; }}\n", "!".repeat(70_000)));
    let out = d.nagz(".", &[".", "--base", "main"]);
    assert_eq!(out.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&out.stderr).contains("error: src/lib.rs wasn't checked: "));
    // The other way round, the head is checked and what it adds isn't known.
    d.git(&["commit", "-q", "-a", "-m", "deep"]);
    d.write("src/lib.rs", "pub unsafe fn f() {}\n");
    let out = d.nagz(".", &[".", "--base", "main"]);
    assert_eq!(out.status.code(), Some(4));
    assert_eq!(places(&out), ["src/lib.rs:1:1"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("error: src/lib.rs wasn't checked at the base"));
}

#[test]
fn a_flat_file_is_checked_however_long_it_is() {
    let d = Dir::new();
    d.write("Cargo.toml", "[package]\nname = \"a\"\nedition = \"2024\"\n[lints.clippy]\nunwrap_used = \"warn\"\n");
    let each = |line: &str| (0..8_000).map(|i| line.replace('N', &i.to_string())).collect::<String>();
    for text in [
        each("pub fn fN<T>(a: V<T>, b: u8) -> V<u8> { a }\n"),
        each("#[repr(C)] #[derive(Copy, Clone)] pub struct SN { pub a: u8 }\n"),
        // The lifetime is used: `extra_unused_lifetimes` (batch 12) reports one that isn't.
        each("impl<'a> T<'a> for S<N> { const A: u8 = N; }\n"),
        format!("pub fn f() {{ match a {{ {} }} }}\n", each("A::B { .. } if c => { d() }\n\"N\" => { d() }\n")),
        format!("pub fn f() {{ {} }}\n", each("if a == N { b() } else { c() }\nfor a in b { c() }\n")),
    ] {
        d.write("src/lib.rs", &format!("{text}{UNWRAP}"));
        let out = d.nagz(".", &["."]);
        assert_eq!(out.status.code(), Some(0), "{}: {}", &text[..40], String::from_utf8_lossy(&out.stderr));
        assert_eq!(places(&out).len(), 1);
    }
}

#[cfg(unix)]
#[test]
fn a_chain_of_symlinks_is_followed() {
    let d = Dir::new();
    d.write("Cargo.toml", "[package]\nname = \"a\"\nedition = \"2024\"\n[lints.clippy]\nunwrap_used = \"warn\"\n");
    d.write("src/lib.rs", "#[allow(clippy::unwrap_used)]\n#[path = \"../b/../z.rs\"]\npub mod z;\n");
    d.write("other/deep/x", "");
    d.write("other/z.rs", UNWRAP);
    std::os::unix::fs::symlink("other/deep", d.0.join("a")).expect("a symlink");
    std::os::unix::fs::symlink("a", d.0.join("b")).expect("a symlink");
    assert_eq!(places(&d.nagz(".", &["."])), [""; 0]);
}

#[test]
fn a_long_chain_is_checked() {
    let d = Dir::new();
    d.write("Cargo.toml", "[package]\nname = \"a\"\nedition = \"2024\"\n[lints.clippy]\nunwrap_used = \"warn\"\n");
    // Each nearly as deep as what is checked (1,000 nodes of the tree in each other), in a macro's arguments too.
    for (text, want) in [
        (format!("pub fn f() {{\n{}x.unwrap(); }}\n", "!".repeat(900)), "src/lib.rs:2:901"),
        (format!("pub fn f() {{ id!(\n{}x.unwrap()); }}\n", "!".repeat(900)), "src/lib.rs:2:901"),
        (format!("pub fn f() {{\na{}.unwrap(); }}\n", ".b()".repeat(900)), "src/lib.rs:2:1"),
    ] {
        d.write("src/lib.rs", &text);
        let out = d.nagz(".", &["."]);
        assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(places(&out), [want]);
    }
}

/// A `#[path]` may name a link that leads out of the project: what is there may be the whole disk, so it isn't walked. The answer tells: a
/// walk would find nothing in this empty directory.
#[cfg(unix)]
#[test]
fn a_link_out_of_the_working_tree_is_not_walked() {
    use nagz::Files;
    let (d, outside) = (Dir::new(), Dir::new());
    d.git(&["init", "-q", "-b", "main"]);
    d.write("in/a.txt", "");
    for (to, at) in [(&*outside.0, "lnk"), (Path::new("in"), "near")] {
        std::os::unix::fs::symlink(to, d.0.join(at)).expect("a symlink");
    }
    let tree = nagz::git::Worktree::new(&d.0).expect("git lists it");
    assert_eq!(["lnk", "in", "near"].map(|dir| tree.omits(Path::new(dir))), [true, false, false]);
}
