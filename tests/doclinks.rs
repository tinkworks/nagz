//! `nagz --doc-links` against real rustdoc on `tests/doc-links-workspace`, and each of its exit codes. rustc's standard
//! library source has to be there (`rustup component add rust-src`).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const LINTS: [&str; 2] = ["rustdoc::broken_intra_doc_links", "rustdoc::private_intra_doc_links"];

/// A directory under `CARGO_TARGET_TMPDIR`, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("nagz-test-doclinks-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&path).expect("a directory");
        Dir(path.canonicalize().expect("a path"))
    }

    fn write(&self, rel: &str, text: &str) -> &Dir {
        let path = self.0.join(rel);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
        std::fs::write(path, text).expect("a file");
        self
    }

    /// A workspace of one library.
    fn library(name: &str, manifest: &str, lib: &str) -> Dir {
        let dir = Dir::new(name);
        let package = "[package]\nname = \"one\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[workspace]\n";
        dir.write("Cargo.toml", &format!("{package}{manifest}")).write("src/lib.rs", lib);
        dir
    }

    fn nagz(&self, args: &[&str]) -> Output {
        self.nagz_under(&[], args)
    }

    /// [`Dir::nagz`] with these variables in its environment.
    fn nagz_under(&self, vars: &[(&str, &str)], args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_nagz"));
        command.arg(&self.0).arg("--doc-links").args(args).env_remove("RUSTDOCFLAGS").env_remove("CARGO_ENCODED_RUSTDOCFLAGS");
        command.env_remove("RUSTFLAGS").env_remove("CARGO_ENCODED_RUSTFLAGS").envs(vars.iter().copied());
        command.output().expect("nagz runs")
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("a directory");
    for entry in std::fs::read_dir(from).expect("a directory") {
        let entry = entry.expect("an entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("a type").is_dir() {
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).expect("a copy");
        }
    }
}

/// `level: message at file:line:column by lint`.
type Findings = BTreeSet<String>;

fn rustdoc(dir: &Dir, args: &[&str]) -> Findings {
    rustdoc_under(dir, &[], args)
}

/// [`rustdoc`] with these variables in cargo's environment.
fn rustdoc_under(dir: &Dir, vars: &[(&str, &str)], args: &[&str]) -> Findings {
    let mut command = Command::new("cargo");
    command.args(["doc", "--workspace", "--no-deps", "--keep-going", "--message-format=json", "--target-dir", "target/rustdoc"]);
    command.args(args).current_dir(&dir.0).env_remove("RUSTDOCFLAGS").env_remove("CARGO_ENCODED_RUSTDOCFLAGS");
    command.env_remove("RUSTFLAGS").env_remove("CARGO_ENCODED_RUSTFLAGS").envs(vars.iter().copied());
    let out = command.output().expect("cargo runs");
    let mut found = Findings::new();
    for line in String::from_utf8(out.stdout).expect("utf-8").lines() {
        let json: serde_json::Value = serde_json::from_str(line).expect("json");
        let message = &json["message"];
        let Some(lint) = message["code"]["code"].as_str().filter(|c| LINTS.contains(c)) else { continue };
        let spans = message["spans"].as_array().expect("spans");
        let span = spans.iter().find(|s| s["is_primary"] == true).expect("a primary span");
        let file = dir.0.join(span["file_name"].as_str().expect("a file")).canonicalize().expect("a path");
        let file = file.strip_prefix(&dir.0).expect("in the workspace").display().to_string();
        let (level, text) = (message["level"].as_str().expect("a level"), message["message"].as_str().expect("a message"));
        found.insert(format!("{level}: {text} at {file}:{}:{} by {lint}", span["line_start"], span["column_start"]));
    }
    found
}

fn nagz(out: &Output) -> Findings {
    let text = String::from_utf8(out.stdout.clone()).expect("utf-8");
    let blocks = text.split("\n\n").filter(|b| !b.is_empty());
    blocks
        .map(|b| {
            let lines: Vec<&str> = b.lines().collect();
            let place = lines[1].trim_start().trim_start_matches("--> ");
            format!("{} at {place} by {}", lines[0], lines[2].split('`').nth(1).expect("a lint"))
        })
        .collect()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Both of rustdoc's passes give what real rustdoc gives: the same messages at the same places and levels.
#[test]
fn findings_are_rustdocs() {
    let dir = Dir::new("parity");
    copy(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/doc-links-workspace"), &dir.0);
    // Written here, where no editor or checkout changes them back: a byte order mark, and Windows line ends.
    let read = |rel: &str| std::fs::read_to_string(dir.0.join(rel)).expect("a file");
    let (root, written, outside) = (read("links/src/lib.rs"), read("links/src/written.rs"), read("OUTSIDE.md"));
    dir.write("links/src/lib.rs", &format!("\u{feff}{root}"));
    dir.write("links/src/written.rs", &written.replace('\n', "\r\n"));
    dir.write("OUTSIDE.md", &format!("\u{feff}{}", outside.replace('\n', "\r\n")));
    for (args, at_least) in [(&[][..], 422), (&["--document-private-items"][..], 467)] {
        let out = dir.nagz(args);
        let (ours, theirs) = (nagz(&out), rustdoc(&dir, args));
        let only = |a: &Findings, b: &Findings| a.difference(b).cloned().collect::<Vec<_>>().join("\n  ");
        assert!(
            ours == theirs,
            "{args:?}\nonly nagz:\n  {}\nonly rustdoc:\n  {}\n{}",
            only(&ours, &theirs),
            only(&theirs, &ours),
            stderr(&out)
        );
        assert!(theirs.len() >= at_least, "rustdoc found only {} in {args:?}", theirs.len());
        assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    }
    // One package: only its findings.
    let out = dir.nagz(&["--package", "dep"]);
    assert!(nagz(&out).iter().all(|f| f.contains(" at dep/src/lib.rs:")) && !nagz(&out).is_empty(), "{}", stderr(&out));
    assert_eq!(out.status.code(), Some(0), "dep's are warnings: {}", stderr(&out));
    let out = dir.nagz(&["--package", "no-such-package"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
}

#[test]
fn right_links_are_a_pass() {
    let dir =
        Dir::library("pass", "[lints.rustdoc]\nbroken_intra_doc_links = \"deny\"\n", "//! [`One`]\n\n/// [`str::len`]\npub struct One;\n");
    let out = dir.nagz(&[]);
    assert_eq!((out.status.code(), out.stdout.len()), (Some(0), 0), "{}", stderr(&out));
    assert!(stderr(&out).contains("crates=1 items=2 links=2 findings=0 unresolved=0"), "{}", stderr(&out));
}

/// Nothing that stops the workspace from loading is a pass, though rust-analyzer would go on without it.
#[test]
fn a_workspace_that_does_not_load_is_an_error() {
    let no_manifest = Dir::new("no-manifest");
    no_manifest.write("Cargo.toml", "not a manifest").write("src/lib.rs", "//! Docs.\n");
    let no_dependency = Dir::library("no-dependency", "[dependencies]\ngone = { path = \"gone\" }\n", "//! Docs.\n");
    let build_script = Dir::library("build-script", "", "//! Docs.\n");
    build_script.write("build.rs", "fn main() { panic!(\"no\") }\n");
    for dir in [no_manifest, no_dependency, build_script] {
        let out = dir.nagz(&[]);
        assert_eq!((out.status.code(), out.stdout.len()), (Some(4), 0), "{}: {}", dir.0.display(), stderr(&out));
        assert!(stderr(&out).starts_with("nagz --doc-links: "), "{}", stderr(&out));
    }
}

/// Names that aren't there, though the docs have no wrong link.
#[test]
fn an_unresolved_module_import_or_macro_is_not_a_pass() {
    let dir = Dir::library("unresolved", "", "//! Docs.\nmod gone;\nuse lost::Thing;\nmissing!();\n");
    let out = dir.nagz(&[]);
    assert_eq!((out.status.code(), out.stdout.len()), (Some(5), 0), "{}", stderr(&out));
    for gap in ["unresolved module: mod gone;", "unresolved import: use lost::Thing;", "unresolved macro: missing"] {
        assert!(stderr(&out).contains(&format!("not resolved: src/lib.rs: {gap}")), "{gap}: {}", stderr(&out));
    }
}

/// A macro that rustc expands and rust-analyzer doesn't: the findings there are, and not a pass.
#[test]
fn what_is_not_expanded_is_not_a_pass() {
    let dir = Dir::library(
        "gap",
        "members = [\"picky\"]\n\n[dependencies]\npicky = { path = \"picky\" }\n",
        "//! [`Gone`]\n\npicky::items!();\n",
    );
    dir.write("picky/Cargo.toml", "[package]\nname = \"picky\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[lib]\nproc-macro = true\n");
    dir.write(
        "picky/src/lib.rs",
        "use proc_macro::TokenStream;\n\n#[proc_macro]\npub fn items(_: TokenStream) -> TokenStream {\n    \
         let host = std::env::current_exe().unwrap();\n    \
         assert!(host.file_stem().unwrap() == \"rustc\" || host.file_stem().unwrap() == \"rustdoc\", \"not for {host:?}\");\n    \
         TokenStream::new()\n}\n",
    );
    let out = dir.nagz(&[]);
    assert_eq!(out.status.code(), Some(5), "{}", stderr(&out));
    assert_eq!(nagz(&out).len(), 1);
    assert!(stderr(&out).contains("not resolved: src/lib.rs: macro not expanded: picky::items"), "{}", stderr(&out));
}

/// Docs, files and targets that aren't read are each named, and not a pass, though what is read has no wrong link.
#[test]
fn what_is_not_read_is_not_a_pass() {
    let lib = r#"//! Docs.
#![doc = include_str!("GONE.md")]
#![doc = include_str!("latin1.md")]

mod latin1;
mod typo;

#[doc = concat!("In a macro: ", include_str!("../../outside.md"))]
pub struct Outside;
#[doc = env!("NAGZ_TEST_NOT_SET")]
pub struct Environment;
#[doc = concat!("At ", line!())]
pub struct Line;
#[cfg_attr(all(), doc = "Fine.", doc = missing!())]
pub struct Macro;
#[doc = include_str!("GONE_TOO.md")]
struct Private;
#[doc = concat!("At ", line!(), ", where nobody looks")]
struct Unseen;
/// [`pointer::add`]
pub struct Pointer;
"#;
    let dir = Dir::library("unread", "\n[[example]]\nname = \"shown\"\ndoc = true\n", lib);
    dir.write("src/typo.rs", "/// Docs.\npub struct Before;\n\npub fn a( { }\n").write("examples/shown.rs", "//! [`Gone`]\nfn main() {}\n");
    for file in ["src/latin1.rs", "src/latin1.md"] {
        std::fs::write(dir.0.join(file), b"//! [`Gone`] \xe9\n").expect("a file");
    }
    let out = dir.nagz(&[]);
    assert_eq!((out.status.code(), out.stdout.len()), (Some(5), 0), "{}", stderr(&out));
    for gap in [
        "src/lib.rs: docs not read: doc = include_str!(\"GONE.md\"): ",
        "src/lib.rs: docs not read: doc = include_str!(\"latin1.md\"): ",
        "src/lib.rs: docs not read: doc = concat!(\"In a macro: \", include_str!(\"../../outside.md\")): ",
        "src/lib.rs: docs not read: doc = env!(\"NAGZ_TEST_NOT_SET\"): ",
        "src/lib.rs: docs not read: doc = concat!(\"At \", line!()): ",
        "src/lib.rs: docs not read: doc = missing!(): unresolved macro",
        "src/lib.rs: docs not read: doc = include_str!(\"GONE_TOO.md\"): ",
        "src/lib.rs: [pointer::add]: ",
        "src/latin1.rs: not read: it isn't UTF-8",
        "src/typo.rs:4: syntax error: ",
        "examples/shown.rs: not read: example with `doc = true`",
    ] {
        assert!(stderr(&out).contains(gap), "{gap}: {}", stderr(&out));
    }
    assert!(!stderr(&out).contains("where nobody looks"), "{}", stderr(&out));
}

/// Flags from every place cargo has for them, and the `cfg`s of `rustflags`, which rustdoc doesn't get.
#[test]
fn flags_are_cargos() {
    let dir = Dir::library(
        "flags",
        "\n[lints.rust]\nunexpected_cfgs = \"allow\"\n",
        "//! [`Special`], [`Documented`], [`Both`], [`Gone`].\n\n/// For rustc.\n#[cfg(special)]\npub struct Special;\n\n\
         /// For rustdoc.\n#[cfg(documented)]\npub struct Documented;\n\n/// For both.\n#[cfg(both)]\npub struct Both;\n",
    );
    dir.write(
        ".cargo/config.toml",
        "include = [\"more.toml\"]\n\n[build]\nrustflags = [\"--cfg\", \"special\", \"--cfg=both\"]\n\
         rustdocflags = [\"--cfg\", \"special\"]\n\n\
         [target.'cfg(all())']\nrustdocflags = [\"-D\", \"warnings\", \"--cfg=both\"]\n\n\
         [target.'cfg(not(all()))']\nrustdocflags = [\"-A\", \"warnings\"]\n",
    );
    dir.write(".cargo/more.toml", "[target.'cfg(all())']\nrustdocflags = [\"--cfg\", \"documented\"]\n");
    let out = dir.nagz(&[]);
    assert_eq!(nagz(&out), rustdoc(&dir, &[]), "{}", stderr(&out));
    // `Special` and `Gone`.
    assert_eq!((nagz(&out).len(), out.status.code()), (2, Some(1)), "{}", stderr(&out));
}

/// `debug_assertions` is on in a crate's own docs whatever the profile says, and follows the profile where others use the
/// crate.
#[test]
fn debug_assertions_are_rustdocs() {
    let docs = "/// [`GoneInDebug`]\n#[cfg(debug_assertions)]\npub fn debug() {}\n\n\
                /// [`GoneInRelease`]\n#[cfg(not(debug_assertions))]\npub fn release() {}\n";
    let lib = format!("//! [`debug`], [`release`], [`dep::debug`], [`dep::release`].\n\n{docs}");
    let of = |name: &str, member: bool, profile: &str| {
        let member = if member { "members" } else { "exclude" };
        let dir = Dir::library(name, &format!("{member} = [\"dep\"]\n\n[dependencies]\ndep = {{ path = \"dep\" }}\n\n{profile}"), &lib);
        dir.write("dep/Cargo.toml", "[package]\nname = \"dep\"\nversion = \"0.0.0\"\nedition = \"2024\"\n").write("dep/src/lib.rs", docs);
        dir
    };
    let off = "[profile.dev]\ndebug-assertions = false\n";
    // Not a member, and the profile says no: the dependency alone is without.
    let dir = of("assertions-off", false, off);
    let out = dir.nagz(&[]);
    let found = nagz(&out);
    assert_eq!(found, rustdoc(&dir, &[]), "{}", stderr(&out));
    for link in ["GoneInDebug", "release", "dep::debug"] {
        assert!(found.iter().any(|f| f.contains(&format!("unresolved link to `{link}` at src/lib.rs"))), "{link}: {found:?}");
    }
    assert_eq!((found.len(), out.status.code()), (3, Some(0)), "{}", stderr(&out));
    // A member is there twice for cargo, with other items each time, here in an included file.
    let dir = of("assertions-off-member", true, off);
    dir.write("dep/src/lib.rs", "include!(\"items.rs\");\n").write("dep/src/items.rs", docs);
    let out = dir.nagz(&[]);
    assert_eq!(out.status.code(), Some(5), "{}", stderr(&out));
    assert!(stderr(&out).contains("dep: the profile builds it without `debug_assertions`"), "{}", stderr(&out));
    // No other crate's links, so none that can be wrong.
    let out = dir.nagz(&["--package", "dep"]);
    assert_eq!((nagz(&out).len(), out.status.code()), (1, Some(0)), "{}", stderr(&out));
}

/// Links that crash rustdoc, which then documents nothing.
#[test]
fn what_rustdoc_crashes_on_is_not_a_pass() {
    let block = "//! Docs.\n\npub struct Good;\n\n/// [`Good`]\nunsafe extern \"C\" {\n    pub fn f();\n}\n";
    let note = "//! Docs.\n\npub struct Good;\n\n#[deprecated(note = \"[`Good`]\")]\npub use std::rc::*;\n";
    // Each pass of the block; the note is the same in both.
    let private = &["--document-private-items"][..];
    for (name, lib, passes) in [("crash-block", block, &[(&[][..], true), (private, false)][..]), ("crash-note", note, &[(private, true)])]
    {
        let dir = Dir::library(name, "", lib);
        for &(args, crashes) in passes {
            let doc = Command::new("cargo").args(["doc", "--no-deps"]).args(args).current_dir(&dir.0).output().expect("cargo runs");
            assert_eq!(String::from_utf8_lossy(&doc.stderr).contains("panicked at"), crashes, "{name} {args:?}");
            let out = dir.nagz(args);
            assert_eq!((out.status.code(), out.stdout.len()), (Some(if crashes { 5 } else { 0 }), 0), "{}", stderr(&out));
            assert_eq!(stderr(&out).contains("src/lib.rs: [Good]: rustdoc 1.100.1 crashes"), crashes, "{}", stderr(&out));
        }
    }
}

/// Names and modules of a body's own, and a module with two files, which rustc refuses.
#[test]
fn what_rustdoc_may_see_otherwise_is_not_a_pass() {
    let lib = r#"//! Docs.
pub mod a;
#[path = "b.rs"]
pub mod b;
pub struct Outer;

const _: () = {
    pub struct Inner;
    /// [`Inner`]
    impl Outer {}

    mod inside {
        /// [`Gone`]
        impl Clone for super::Outer {
            fn clone(&self) -> Self {
                super::Outer
            }
        }
    }
};
"#;
    let dir = Dir::library("otherwise", "", lib);
    for file in ["src/a.rs", "src/a/mod.rs", "src/b.rs", "src/b/mod.rs"] {
        dir.write(file, "//! Docs.\n");
    }
    let out = dir.nagz(&[]);
    assert_eq!((out.status.code(), out.stdout.len()), (Some(5), 0), "{}", stderr(&out));
    for gap in [
        "src/lib.rs: [Inner]: it names something else in the body",
        "src/lib.rs: not read: links in the docs of an impl inside a body",
        "is there too, and rustc takes neither for `mod a`",
    ] {
        assert!(stderr(&out).contains(gap), "{gap}: {}", stderr(&out));
    }
    assert!(!stderr(&out).contains("`mod b`"), "{}", stderr(&out));
}

/// `--cap-lints` and `--force-warn`, over the manifest and the attributes.
#[test]
fn caps_and_forced_warnings_are_rustdocs() {
    let lib = "//! [`Gone`]\n\n/// [`Gone`], [`private`]\n#[allow(rustdoc::broken_intra_doc_links)]\npub fn allowed() {}\n\n\
               /// [`Gone`], [`private`]\n#[deny(rustdoc::all)]\npub fn denied() {}\n\nfn private() {}\n";
    let dir = Dir::library("caps", "\n[lints.rustdoc]\nbroken_intra_doc_links = \"deny\"\n", lib);
    let cases = [("\"--cap-lints=warn\"", 4), ("\"--force-warn=rustdoc::broken_intra_doc_links\", \"--cap-lints=allow\"", 3)];
    for (flags, count) in cases {
        dir.write(".cargo/config.toml", &format!("[build]\nrustdocflags = [{flags}]\n"));
        let out = dir.nagz(&[]);
        assert_eq!(nagz(&out), rustdoc(&dir, &[]), "{flags}: {}", stderr(&out));
        assert_eq!(nagz(&out).len(), count, "{flags}: {}", stderr(&out));
    }
}

/// `-D warnings` is that flag at the end of `RUSTDOCFLAGS`, over the manifest, the configuration and the attributes.
#[test]
fn deny_warnings_is_rustdocs() {
    let lib = "//! [`Gone`]\n\n/// [`Gone`], [`private`]\npub fn plain() {}\n\n\
               /// [`Gone`], [`private`]\n#[warn(warnings)]\npub fn warned() {}\n\n\
               /// [`Gone`], [`private`]\n#[allow(rustdoc::all)]\npub fn allowed() {}\n\n\
               /// [`Gone`], [`private`]\n#[warn(rustdoc::all)]\npub fn named() {}\n\nfn private() {}\n";
    let flag = &["--config", "build.rustdocflags=['-D', 'warnings']"][..];
    for (name, manifest, config) in [
        ("deny-manifest", "\n[lints.rustdoc]\nprivate_intra_doc_links = \"allow\"\n", "[]"),
        ("deny-allowed", "", "['-A', 'warnings']"),
        ("deny-capped", "", "['--cap-lints=warn']"),
    ] {
        let dir = Dir::library(name, manifest, lib);
        dir.write(".cargo/config.toml", &format!("[build]\nrustdocflags = {config}\n"));
        let out = dir.nagz(&["-D", "warnings"]);
        assert_eq!(nagz(&out), rustdoc(&dir, flag), "{name}: {}", stderr(&out));
        assert_ne!(nagz(&out), Findings::new(), "{name}");
        assert_eq!(out.status.code(), Some(i32::from(name != "deny-capped")), "{name}");
    }
}

/// `RUSTFLAGS` gives rustdoc no level: a broken link stays a warning under its `-D warnings`, and nothing in it is refused.
#[test]
fn rustflags_give_doc_links_no_level() {
    let dir = Dir::library("rustflags", "", "//! [`Gone`]\n");
    for flags in ["-D warnings", "--force-warn clippy::unwrap_used", "-D clippy::unwrap_used --cap-lints=allow"] {
        let vars = [("RUSTFLAGS", flags)];
        let out = dir.nagz_under(&vars, &[]);
        assert_eq!(out.status.code(), Some(0), "{flags}: {}", stderr(&out));
        assert_eq!(nagz(&out), rustdoc_under(&dir, &vars, &[]), "{flags}");
        assert!(nagz(&out).iter().all(|found| found.starts_with("warning")) && !nagz(&out).is_empty(), "{flags}");
    }
}

/// The group `warnings`, and a `forbid` of a group, in a manifest or a crate's root, with other levels in attributes below.
#[test]
fn groups_are_rustdocs() {
    let inner = [
        "warn(warnings)",
        "deny(warnings)",
        "allow(warnings)",
        "warn(rustdoc::all)",
        "deny(rustdoc::all)",
        "allow(rustdoc::broken_intra_doc_links)",
        "allow(dead_code)",
    ];
    let modules = inner.iter().enumerate().map(|(i, a)| format!("pub mod m{i} {{\n    //! [`Gone{i}`]\n    #![{a}]\n}}\n"));
    let modules: String = modules.collect();
    let dir = Dir::new("groups");
    dir.write("Cargo.toml", "[workspace]\nmembers = [\"p*\"]\nresolver = \"3\"\n");
    let packages = [
        ("", "#![allow(warnings)]"),
        ("", "#![deny(warnings)]"),
        ("[lints.rust]\nwarnings = \"allow\"\n", ""),
        ("[lints.rust]\nwarnings = \"deny\"\n", ""),
        ("[lints.rust]\nwarnings = \"forbid\"\n", ""),
        ("[lints.rustdoc]\nall = \"forbid\"\n", ""),
    ];
    for (i, (lints, attribute)) in packages.into_iter().enumerate() {
        let package = format!("[package]\nname = \"p{i}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n{lints}");
        dir.write(&format!("p{i}/Cargo.toml"), &package).write(&format!("p{i}/src/lib.rs"), &format!("{attribute}\n{modules}"));
    }
    let out = dir.nagz(&[]);
    assert_eq!(nagz(&out), rustdoc(&dir, &[]), "{}", stderr(&out));
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
}

/// What can't be listed or opened may have docs, though cargo goes on without a closed `src/bin`.
#[cfg(unix)]
#[test]
fn what_cannot_be_opened_is_not_a_pass() {
    use std::os::unix::fs::PermissionsExt;
    for (name, closed, code) in
        [("closed-module", "src/m.rs", 5), ("closed-source", "src", 4), ("closed-binaries", "src/bin", 5), ("closed-members", "crates", 4)]
    {
        let dir = Dir::library(name, "members = [\"crates/*\"]\n", "//! Docs.\nmod m;\n");
        let member = "[package]\nname = \"c\"\nversion = \"0.0.0\"\nedition = \"2024\"\n";
        dir.write("crates/c/Cargo.toml", member).write("crates/c/src/lib.rs", "//! Docs.\n");
        dir.write("src/m.rs", "//! Docs.\n").write("src/bin/b.rs", "//! [`Gone`]\nfn main() {}\n");
        let path = dir.0.join(closed);
        let mode = |mode| std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("a path of ours");
        mode(0o000);
        let opened = std::fs::File::open(&path).is_ok();
        let out = dir.nagz(&["--package", "one"]);
        mode(0o755);
        // Root opens everything.
        if !opened {
            assert_eq!(out.status.code(), Some(code), "{name}: {}", stderr(&out));
        }
    }
}

/// Doc links that were asked for and couldn't be checked are never a pass, whatever else was asked: each reason with each
/// set of options that goes with `--doc-links`.
#[test]
fn what_was_not_checked_is_not_a_pass_with_any_option() {
    // Cargo alone would check the workspace around it: here, nagz's own.
    let no_rust_file = Dir::new("no-rust-file");
    no_rust_file.write("notes.txt", "Nothing to check.\n");
    let no_crate = Dir::new("no-crate");
    no_crate.write("Cargo.toml", "[workspace]\nmembers = []\n").write("loose.rs", "//! [`Gone`]\n");
    let no_target = Dir::new("no-target");
    let package = "[package]\nname = \"one\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[workspace]\n";
    no_target.write("Cargo.toml", package).write("src/loose.rs", "//! [`Gone`]\n");
    let no_docs = Dir::library("no-docs", "\n[lib]\ndoc = false\n", "//! [`Gone`]\n");
    let not_utf8 = Dir::library("skipped", "", "//! Docs.\nmod latin1;\n");
    std::fs::write(not_utf8.0.join("src/latin1.rs"), b"//! [`Gone`] \xe9\n").expect("a file");
    let root_not_utf8 = Dir::library("skipped-root", "", "");
    std::fs::write(root_not_utf8.0.join("src/lib.rs"), b"//! [`Gone`] \xe9\n").expect("a file");
    // A finding at deny in what was checked: the code still says that the rest wasn't.
    let denied = Dir::library("skipped-denied", "\n[lints.rustdoc]\nall = \"deny\"\n", "//! [`Gone`]\nmod gone;\n");
    let deny = &["-D", "warnings"][..];
    let all = [&[][..], deny, &["--document-private-items", "-D", "warnings"], &["--package", "one"]];
    for (dir, code, options) in [
        (&no_rust_file, 2, &all[..]),
        (&no_crate, 4, &all),
        (&no_target, 4, &all),
        (&no_docs, 4, &[deny]),
        (&not_utf8, 5, &[deny]),
        (&root_not_utf8, 5, &[&["--document-private-items"]]),
        (&denied, 5, &[&[]]),
    ] {
        for args in options {
            let out = dir.nagz(args);
            assert_eq!(out.status.code(), Some(code), "{} {args:?}: {}", dir.0.display(), stderr(&out));
            assert!(stderr(&out).contains("nagz --doc-links: ") || stderr(&out).contains("not resolved: "), "{}", stderr(&out));
        }
    }
}

/// The docs on a glob `pub use` of names that a glob which isn't `pub` has brought in before it.
#[test]
fn docs_on_a_glob_behind_a_private_one_are_read() {
    let lib = "pub mod a {\n    pub struct A;\n    pub enum E { V }\n}\nmod p {\n    pub struct P;\n}\npub use a::*;\n\
               pub mod b {\n    use super::*;\n    /// [`Nope1`]\n    pub use super::a::*;\n}\n\
               pub mod c {\n    /// [`Nope2`]\n    use super::a::*;\n    /// [`Nope3`]\n    pub use super::a::*;\n    \
               /// [`Nope4`]\n    pub use super::a::*;\n}\n\
               pub mod d {\n    /// [`Nope5`]\n    pub(crate) use super::p::*;\n    /// [`Nope6`]\n    pub use super::p::*;\n}\n\
               pub mod e {\n    use super::a::E::*;\n    /// [`Nope7`]\n    pub use super::a::E::*;\n}\n\
               mod q {\n    use super::p::*;\n    /// [`Nope8`]\n    pub use super::p::*;\n}\npub use q::P as R;\n\
               pub mod r {\n    use super::c::*;\n    /// [`Nope9`]\n    pub use super::q::*;\n    \
               /// [`Nope10`]\n    pub use super::c::*;\n}\n";
    let dir = Dir::library("behind", "", lib);
    for args in [&[][..], &["--document-private-items"]] {
        let out = dir.nagz(args);
        assert_eq!(nagz(&out), rustdoc(&dir, args), "{args:?}: {}", stderr(&out));
        for link in ["Nope1", "Nope3", "Nope7"] {
            assert!(nagz(&out).iter().any(|f| f.contains(link)), "{link} {args:?}");
        }
    }
}

#[test]
fn it_takes_no_base() {
    let out = Dir::new("base").nagz(&["--base", "HEAD"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
}
