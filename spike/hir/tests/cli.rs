//! The built binary on small crates: what it can't check is named and the exit code says so, never "0 findings".
//! Crates are written under `CARGO_TARGET_TMPDIR`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const UNWRAP: &str = "pub fn f() { Some(1u8).unwrap(); }\n";

/// A crate `name` whose `src/lib.rs` is `lib`, in a directory of its own and a workspace of its own: the directory is under
/// the spike's `target/` by default, and cargo would otherwise take it for a member of the spike's workspace.
fn krate(name: &str, lib: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("cli-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).expect("a directory");
    let manifest = format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[workspace]\n");
    std::fs::write(dir.join("Cargo.toml"), manifest).expect("a manifest");
    std::fs::write(dir.join("src/lib.rs"), lib).expect("a file");
    dir
}

fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out: Output = Command::new(env!("CARGO_BIN_EXE_nagz-hir-spike")).arg(dir).args(args).output().expect("the binary runs");
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    (out.status.code().expect("an exit code"), text(&out.stdout), text(&out.stderr))
}

#[test]
fn a_crate_with_a_finding_exits_0() {
    let (code, stdout, stderr) = run(&krate("clean", UNWRAP), &[]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("unwrap_used"), "{stdout}");
}

fn names_the_file(what: &str, expected: &str, prepare: impl FnOnce(&Path)) {
    let dir = krate(what, "mod a;\n");
    prepare(&dir.join("src"));
    let (code, stdout, stderr) = run(&dir, &[]);
    assert_eq!(code, 3, "{what}: {stderr}");
    assert!(stderr.contains("not linted: ") && stderr.contains(expected), "{what}: {stderr}");
    assert!(!stdout.contains("unwrap_used"), "{what}: {stdout}");
}

#[test]
fn a_module_file_that_is_missing_is_named() {
    names_the_file("missing", "the file of `mod a;` at src/lib.rs:1", |_| {});
}

#[test]
fn a_module_file_that_is_not_utf8_is_named() {
    names_the_file("not-utf8", "src/a.rs isn't UTF-8", |src| std::fs::write(src.join("a.rs"), [0xff, 0xfe, b'f']).expect("a file"));
}

#[test]
fn a_module_file_that_cannot_be_read_is_named() {
    // A directory where the file should be can't be read as one, whoever runs this.
    names_the_file("unreadable", "the file of `mod a;` at src/lib.rs:1", |src| std::fs::create_dir(src.join("a.rs")).expect("a directory"));
}

#[test]
fn a_module_file_without_permission_is_named() {
    use std::os::unix::fs::PermissionsExt;
    let dir = krate("mode-000", "mod a;\n");
    let file = dir.join("src/a.rs");
    std::fs::write(&file, UNWRAP).expect("a file");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).expect("a mode");
    let (code, _, stderr) = run(&dir, &[]);
    // A process that may read anything (root) reads this file, and finds what is in it.
    let readable = std::fs::read(&file).is_ok();
    assert_eq!(code, if readable { 0 } else { 3 }, "{stderr}");
    if !readable {
        assert!(stderr.contains("not linted: the file of `mod a;`"), "{stderr}");
    }
}

fn names_the_include(what: &str, lib: &str, expected: &str, prepare: impl FnOnce(&Path)) {
    let dir = krate(what, lib);
    prepare(&dir.join("src"));
    let (code, stdout, stderr) = run(&dir, &[]);
    assert_eq!(code, 3, "{what}: {stderr}");
    assert!(stderr.contains("not linted: ") && stderr.contains(expected), "{what}: {stderr}");
    assert!(!stdout.contains("unwrap_used") || stdout.contains("src/lib.rs:1:14"), "{what}: {stdout}");
}

#[test]
fn an_include_of_a_missing_file_is_named() {
    names_the_include("include-missing", "include!(\"a.rs\");\n", "the `include!` at src/lib.rs:1", |_| {});
}

#[test]
fn an_include_of_an_unreadable_file_is_named() {
    // A directory where the file should be can't be read as one, whoever runs this.
    names_the_include("include-dir", "include!(\"a.rs\");\n", "the `include!` at src/lib.rs:1", |src| {
        std::fs::create_dir(src.join("a.rs")).expect("a directory")
    });
}

#[test]
fn an_include_of_a_file_that_is_not_utf8_is_named() {
    names_the_include("include-not-utf8", "include!(\"a.rs\");\n", "src/a.rs isn't UTF-8", |src| {
        std::fs::write(src.join("a.rs"), [0xff, 0xfe, b'f']).expect("a file")
    });
}

#[test]
fn an_include_in_an_expression_is_named() {
    names_the_include("include-expression", "pub const X: u8 = include!(\"a.in\");\n", "the `include!` at src/lib.rs:1", |_| {});
}

#[test]
fn an_include_in_a_file_below_the_root_is_named() {
    names_the_include("include-nested", "mod a;\n", "the `include!` at src/a.rs:2", |src| {
        std::fs::write(src.join("a.rs"), "pub fn f() {}\ninclude!(\"b.rs\");\n").expect("a file")
    });
}

#[test]
fn a_path_attribute_to_a_missing_file_is_named() {
    names_the_file("path-missing", "the file of `mod a;` at src/lib.rs:2", |src| {
        std::fs::write(src.join("lib.rs"), "pub fn f() {}\n#[path = \"nothing.rs\"]\nmod a;\n").expect("a file")
    });
}

#[test]
fn an_include_that_is_there_is_linted() {
    let dir = krate("include-present", "include!(\"a.rs\");\n");
    std::fs::write(dir.join("src/a.rs"), UNWRAP).expect("a file");
    let (code, stdout, stderr) = run(&dir, &[]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("unwrap_used"), "{stdout}");
}

/// What an `include_str!` holds is a `&str` whatever it is, so no lint reads it: a missing file is rustc's error, not a
/// check nagz skipped.
#[test]
fn an_include_str_of_a_missing_file_changes_nothing() {
    let dir = krate("include-str", "pub const S: &str = include_str!(\"nothing.txt\");\n");
    let (code, _, stderr) = run(&dir, &[]);
    assert_eq!(code, 0, "{stderr}");
}

#[test]
fn a_crate_root_that_is_not_utf8_is_named() {
    let dir = krate("root-not-utf8", "");
    std::fs::write(dir.join("src/lib.rs"), [0xff, 0xfe, b'f']).expect("a file");
    let (code, _, stderr) = run(&dir, &[]);
    assert_eq!(code, 3, "{stderr}");
    assert!(stderr.contains("not linted: src/lib.rs isn't UTF-8"), "{stderr}");
}

#[test]
fn a_crate_root_without_permission_is_named() {
    use std::os::unix::fs::PermissionsExt;
    let dir = krate("root-mode-000", UNWRAP);
    let file = dir.join("src/lib.rs");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).expect("a mode");
    let (code, _, stderr) = run(&dir, &[]);
    // A process that may read anything (root) reads this file, and finds what is in it.
    let readable = std::fs::read(&file).is_ok();
    assert_eq!(code, if readable { 0 } else { 3 }, "{stderr}");
    if !readable {
        assert!(stderr.contains("not linted: src/lib.rs can't be read"), "{stderr}");
    }
}

#[test]
fn a_module_file_that_is_there_is_linted() {
    let dir = krate("present", "mod a;\n");
    std::fs::write(dir.join("src/a.rs"), UNWRAP).expect("a file");
    let (code, stdout, stderr) = run(&dir, &[]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("src/a.rs:1"), "{stdout}");
}

#[test]
fn a_build_script_that_panics_is_named() {
    let dir = krate("build-panic", UNWRAP);
    std::fs::write(dir.join("build.rs"), "fn main() { panic!(\"no\"); }\n").expect("a build script");
    let (code, _, stderr) = run(&dir, &[]);
    assert_eq!(code, 3, "{stderr}");
    assert!(stderr.contains("not linted: a build script failed"), "{stderr}");
}

#[test]
fn a_folder_without_a_crate_is_an_error_not_a_panic() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cli-no-crate");
    std::fs::create_dir_all(&dir).expect("a directory");
    let (code, _, stderr) = run(&dir, &[]);
    assert_eq!(code, 2, "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
}

#[test]
fn a_manifest_without_targets_is_an_error_not_a_panic() {
    let dir = krate("no-targets", "");
    std::fs::remove_file(dir.join("src/lib.rs")).expect("a file");
    let (code, _, stderr) = run(&dir, &[]);
    assert_ne!(code, 101, "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert!(code == 2 || code == 3, "{code}: {stderr}");
}

#[test]
fn an_edit_of_a_file_the_workspace_does_not_have_is_an_error_not_a_panic() {
    let dir = krate("edit-unknown", UNWRAP);
    let (code, _, stderr) = run(&dir, &["--edit", "src/nothing.rs", "--body"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("--edit src/nothing.rs"), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
}

/// What the process holds after edits that differ in their types, and how often the engine pruned: `--random` prints both
/// every 25 edits. Each edit puts in `types` types of lengths no edit before used, so what rust-analyzer interns for the
/// process grows with the edits; an edit that undoes the last would leave nothing behind. The process holds one database,
/// so no prune is ever skipped. Each test has its crate in a directory of its own (`name`): they run side by side.
fn live_after(name: &str, edits: usize, types: usize, prune: &[&str]) -> Vec<(usize, usize, usize)> {
    let lib: String = (0..6).map(|n| format!("pub fn f{n}(x: Option<u8>) -> u8 {{ x.unwrap_or(0) }}\n")).collect();
    let dir = krate(name, &lib);
    let (edits, types) = (edits.to_string(), types.to_string());
    let (code, _, stderr) = run(&dir, &[&["--random", &edits, "--seed", "3", "--types", &types], prune].concat());
    assert_eq!(code, 0, "{stderr}");
    let live = |l: &str| {
        let (_, rest) = l.split_once("random edit ")?;
        let (n, rest) = rest.split_once(':')?;
        let (_, rest) = rest.split_once("live ")?;
        let (mb, rest) = rest.split_once(" MB")?;
        let count = |what: &str| rest.split(", ").find_map(|part| part.strip_suffix(what)?.parse::<usize>().ok());
        assert_eq!(count(" skipped"), Some(0), "{l}");
        Some((n.parse().ok()?, mb.parse().ok()?, count(" prunes")?))
    };
    stderr.lines().filter_map(live).collect()
}

fn at(live: &[(usize, usize, usize)], n: usize) -> (usize, usize) {
    live.iter().find(|(edit, ..)| *edit == n).map(|&(_, mb, prunes)| (mb, prunes)).expect("a measure")
}

/// Edits that undo each other leave the same live bytes (the same 196 MB at every 25th edit of 400): nothing new is
/// interned, and nothing needs a prune.
#[test]
fn live_bytes_stay_flat_over_edits_that_repeat_their_types() {
    let live = live_after("live-repeat", 300, 1, &[]);
    assert!(at(&live, 300).0 <= at(&live, 100).0 + 2, "{live:?}");
    assert_eq!(at(&live, 300).1, 0, "{live:?}");
}

/// Edits that differ in their types: rust-analyzer interns each for the process, and only a collection frees them. With
/// a limit of 4 MB over the level the engine collects, and live bytes stay within 6 MB of what they were at edit 100.
#[test]
fn live_bytes_stay_flat_over_edits_that_differ_in_their_types() {
    let live = live_after("live-slack", 300, 300, &["--slack", "4"]);
    assert!(at(&live, 300).0 <= at(&live, 100).0 + 6, "live bytes grew: {live:?}");
    assert!(at(&live, 300).1 >= 2, "it never pruned: {live:?}");
}

/// The same edits without pruning: what the test above would find if the engine didn't prune (206 to 225 MB here).
#[test]
fn live_bytes_grow_over_edits_that_differ_in_their_types_without_pruning() {
    let live = live_after("live-no-prune", 300, 300, &["--no-prune"]);
    assert!(at(&live, 300).0 > at(&live, 100).0 + 6, "{live:?}");
    assert_eq!(at(&live, 300).1, 0, "{live:?}");
}

const MAC: &str = "aarch64-apple-darwin";

/// One line for each error that only the macOS code has.
const MAC_ERRORS: &str = r#"
fn takes(_: u8) {}
#[cfg(target_os = "macos")]
mod mac {
    use crate::NotThere;
    pub fn f() {
        crate::takes(1, 2);
        crate::takes("a");
        not_there();
    }
}
#[cfg(target_os = "macos")]
mod methods;
"#;

fn codes(stdout: &str) -> Vec<(u32, String)> {
    let line = |l: &str| l.split(':').nth(1)?.parse().ok();
    let places = stdout.lines().filter(|l| l.trim_start().starts_with("--> ")).filter_map(line);
    let codes = stdout.lines().filter_map(|l| Some(l.trim().strip_prefix("= note: `")?.trim_end_matches('`').to_owned()));
    places.zip(codes).collect()
}

#[test]
fn errors_of_another_target_are_only_found_with_it() {
    let dir = krate("errors", MAC_ERRORS);
    // In a file of its own: beside a name that is missing it would be held back.
    std::fs::write(dir.join("src/methods.rs"), "\nfn f() { \"a\".not_there(); }\n").expect("a file");
    let (code, stdout, stderr) = run(&dir, &["--errors", "--target", MAC]);
    assert_eq!(code, 1, "{stderr}");
    let expected = [(5, "E0432"), (7, "E0061"), (8, "E0308"), (9, "E0425"), (2, "E0599")];
    assert_eq!(codes(&stdout), expected.map(|(l, c)| (l, c.to_owned())), "{stdout}");
    // Named, so that the answer doesn't change with the host the test runs on.
    let (code, stdout, stderr) = run(&dir, &["--errors", "--target", "x86_64-unknown-linux-gnu"]);
    assert_eq!((code, codes(&stdout)), (0, Vec::new()), "{stderr}");
}

#[test]
fn errors_for_a_target_rustc_does_not_know_is_an_error() {
    let (code, _, stderr) = run(&krate("errors-target", ""), &["--errors", "--target", "no-such-target"]);
    assert_eq!(code, 2, "{stderr}");
    assert!(stderr.contains("no-such-target"), "{stderr}");
}

#[test]
fn errors_reads_a_cfg_that_is_given() {
    let dir = krate("errors-cfg", "#[cfg(given)]\nfn f() { not_there(); }\n");
    assert_eq!(run(&dir, &["--errors"]).0, 0);
    let (code, stdout, stderr) = run(&dir, &["--errors", "--cfg", "given"]);
    assert_eq!((code, codes(&stdout)), (1, vec![(2, "E0425".to_owned())]), "{stderr}");
}

#[test]
fn errors_leaves_out_an_example_whose_feature_is_off() {
    let dir = krate("errors-feature", "");
    std::fs::create_dir(dir.join("examples")).expect("a directory");
    std::fs::write(dir.join("examples/e.rs"), "fn main() { not_there(); }\n").expect("a file");
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).expect("a manifest");
    let with = |default: &str| {
        let text =
            format!("{manifest}\n[features]\ndefault = [{default}]\nx = []\n\n[[example]]\nname = \"e\"\nrequired-features = [\"x\"]\n");
        std::fs::write(dir.join("Cargo.toml"), text).expect("a manifest");
        run(&dir, &["--errors"]).0
    };
    assert_eq!((with(""), with("\"x\"")), (0, 1));
}

/// What rust-analyzer's diagnostics leave out: a type, a trait, a path's front, and syntax.
#[test]
fn errors_names_types_and_paths_that_name_nothing() {
    let lib = r#"
mod m {}
fn a(_: NoType) {}
fn b() { NoType::new(); }
fn c() { m::no::f(); }
impl NoTrait for u8 {}
fn d<T: Iterator>(_: T::Item, _: m::NoType) -> u32 { u32::MAX }
#[cfg(any())]
fn e(_: NoType) {}
"#;
    let (code, stdout, stderr) = run(&krate("errors-paths", lib), &["--errors"]);
    let expected = [(3, "E0425"), (4, "E0433"), (5, "E0433"), (6, "E0405"), (7, "E0425")];
    assert_eq!((code, codes(&stdout)), (1, expected.map(|(l, c)| (l, c.to_owned())).to_vec()), "{stdout}{stderr}");
    let (code, stdout, _) = run(&krate("errors-syntax", "fn f() { let = 1; }\n"), &["--errors"]);
    assert!(code == 1 && stdout.contains("ra::syntax"), "{stdout}");
}

/// A trait whose import fails leaves its methods missing: only the import is printed, and the rest counted.
#[test]
fn errors_that_follow_from_a_missing_name_are_counted() {
    let fine = "mod t { pub trait T { fn m(&self) {} } impl T for u8 {} }\n";
    let lib = format!("{fine}use t::Missing;\nfn f() {{ 1u8.m(); }}\n");
    let (code, stdout, stderr) = run(&krate("errors-follow", &lib), &["--errors"]);
    assert_eq!((code, codes(&stdout)), (1, vec![(2, "E0432".to_owned())]), "{stdout}");
    assert!(stderr.contains("1 more that may only follow"), "{stderr}");
    // In an inline module, whose names are looked for with its parent's.
    let lib = format!("{fine}mod n {{ fn f(_: NoType) {{ 1u8.m(); }} }}\n");
    let (code, stdout, stderr) = run(&krate("errors-follow-inline", &lib), &["--errors"]);
    assert_eq!((code, codes(&stdout)), (1, vec![(2, "E0425".to_owned())]), "{stdout}");
    assert!(stderr.contains("1 more that may only follow"), "{stderr}");
    let (_, stdout, _) = run(&krate("errors-follow-not", &format!("{fine}fn f() {{ 1u8.m(); }}\n")), &["--errors"]);
    assert_eq!(codes(&stdout), [(2, "E0599".to_owned())], "{stdout}");
}

/// rust-analyzer says nothing of `v`, whose type it doesn't know: the name has to be found in the macro call.
#[test]
fn errors_in_a_macro_calls_arguments_are_found() {
    let lib = r#"
mod m { pub struct Here; impl Here { pub fn new() -> Self { Here } } }
macro_rules! drops { ($($t:tt)*) => {}; }
macro_rules! makes { ($n:ident) => { struct $n; impl $n { fn new() {} } }; }
fn f() {
    let v = vec![NoType::new()];
    v.nope();
    let _ = vec![m::Here::new()];
    assert!(m::no::f());
    println!("{:?}", vec![NoType::new()]);
    drops!(NoType::new());
    drops! { NoType }
}
makes!(Made);
fn g() { assert_eq!(Made::new(), ()); }
macro_rules! items { ($($i:item)*) => { $($i)* } }
macro_rules! nested { ($($t:tt)*) => { items! { $($t)* } } }
#[cfg(windows)]
struct WinOnly;
items! {
    #[cfg(windows)]
    fn off(_: WinOnly) { WinOnly::new(); }
    fn on(_: WinOnly) {}
}
nested! { #[cfg(windows)] mod m2 { fn off(_: super::WinOnly, _: WinOnly) {} } }
fn h() {
    let _ = vec![#[cfg(windows)] WinOnly::new()];
    items! { #[cfg(windows)] fn off() { WinOnly::new(); } }
}
"#;
    let (code, stdout, stderr) = run(&krate("errors-arguments", lib), &["--errors", "--target", MAC]);
    let expected = [(6, "E0433"), (9, "E0433"), (10, "E0433"), (23, "E0425")];
    assert_eq!((code, codes(&stdout)), (1, expected.map(|(l, c)| (l, c.to_owned())).to_vec()), "{stdout}{stderr}");
}

/// An item under an attribute macro is defined in the expansion: its generics, and what its body imports, name something.
#[test]
fn errors_under_an_attribute_macro_are_those_of_its_expansion() {
    let lib = r#"
trait Tr<T> { fn f(&self, _: T); }
struct S;
#[same::same]
impl<T: Send + Sync> Tr<T> for S { fn f(&self, _: T) {} }
#[same::same]
fn a() { use std::collections::HashMap; let _ = HashMap::<u8, u8>::new(); }
#[cfg(windows)]
struct WinOnly;
#[same::same]
fn b() { #[cfg(windows)] let _ = WinOnly::new(); }
struct Local;
impl Local {
    #[same::same]
    fn c<Q: Default>(_: Q) -> Vec<Self> { struct In; let _: In = In; let _ = Q::default(); vec![Local] }
}
#[same::same]
fn d(_: NoType) {
    let _ = vec![NoOther::new()];
}
#[same::gone]
fn e(_: NoType) {}
#[test]
fn t() { NoThird::new(); }
"#;
    let dir = krate("errors-attribute", lib);
    std::fs::create_dir_all(dir.join("same/src")).expect("a directory");
    let text = "[package]\nname = \"same\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[lib]\nproc-macro = true\n";
    std::fs::write(dir.join("same/Cargo.toml"), text).expect("a manifest");
    let same = "use proc_macro::TokenStream;\n#[proc_macro_attribute]\npub fn same(_: TokenStream, item: TokenStream) -> TokenStream { item }\n#[proc_macro_attribute]\npub fn gone(_: TokenStream, _: TokenStream) -> TokenStream { TokenStream::new() }\n";
    std::fs::write(dir.join("same/src/lib.rs"), same).expect("a file");
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).expect("a manifest");
    std::fs::write(dir.join("Cargo.toml"), format!("{manifest}\n[dependencies]\nsame = {{ path = \"same\" }}\n")).expect("a manifest");
    let (code, stdout, stderr) = run(&dir, &["--errors", "--target", MAC]);
    let expected = [(18, "E0425"), (19, "E0433"), (24, "E0433")];
    assert_eq!((code, codes(&stdout)), (1, expected.map(|(l, c)| (l, c.to_owned())).to_vec()), "{stdout}{stderr}");
}

/// The name that is missing is in the macro's own body, where the spike doesn't look: what follows from it is held back, so
/// nothing is printed, and that isn't "none".
#[test]
fn errors_held_back_with_nothing_printed_are_not_none() {
    let lib = "macro_rules! m { () => { NoType::new() } }\nfn f() -> u8 {\n    vec![m!()]\n}\n";
    let (code, stdout, stderr) = run(&krate("errors-held-back", lib), &["--errors"]);
    assert_eq!((code, codes(&stdout)), (3, Vec::new()), "{stdout}{stderr}");
    assert!(stderr.contains("1 more that may only follow"), "{stderr}");
}

#[test]
fn errors_in_a_file_that_a_build_script_wrote_are_named() {
    let dir = krate("errors-generated", "include!(concat!(env!(\"OUT_DIR\"), \"/made.rs\"));\n");
    let build = |text: &str| {
        let main = format!("fn main() {{ std::fs::write(std::env::var(\"OUT_DIR\").unwrap() + \"/made.rs\", {text:?}).unwrap(); }}\n");
        std::fs::write(dir.join("build.rs"), main).expect("a file");
        run(&dir, &["--errors"])
    };
    let (code, _, stderr) = build("fn f() {}");
    assert_eq!(code, 0, "{stderr}");
    let (code, stdout, stderr) = build("fn f() { not_there(); }");
    assert_eq!((code, codes(&stdout)), (3, Vec::new()), "{stdout}{stderr}");
    assert!(stderr.contains("errors not printed: in ") && stderr.contains("made.rs"), "{stderr}");
}

#[test]
fn errors_of_a_field_have_rustcs_codes() {
    let lib = r#"
mod m { #[derive(Default)] pub struct S { pub a: u8, b: u8 } }
struct T { a: u8 }
fn a() -> T { T { a: 1, no: 2 } }
fn b(t: T) { let T { a: _, no: _ } = t; }
fn c(s: m::S) { let m::S { a: _, b: _ } = s; }
fn d() { Missing { a: 1 }; }
"#;
    let (_, stdout, _) = run(&krate("errors-fields", lib), &["--errors"]);
    let expected = [(4, "E0560"), (5, "E0026"), (6, "E0451"), (7, "E0422")];
    assert_eq!(codes(&stdout), expected.map(|(l, c)| (l, c.to_owned())), "{stdout}");
}

/// Each overlay is checked on its own: the files of the one before are the workspace's again.
#[test]
fn errors_of_an_overlay_go_with_it() {
    let dir = krate("errors-overlay", "mod a;\nmod b;\n");
    for name in ["src/a.rs", "src/b.rs"] {
        std::fs::write(dir.join(name), "").expect("a file");
    }
    let overlay = |name: &str, file: &str| {
        let over = dir.join(name);
        std::fs::create_dir_all(over.join("src")).expect("a directory");
        std::fs::write(over.join(file), "fn f() { not_there(); }\n").expect("a file");
        over.display().to_string()
    };
    let (a, b, none) = (overlay("one", "src/a.rs"), overlay("two", "src/b.rs"), overlay("three", "src/no.rs"));
    let (code, stdout, stderr) = run(&dir, &["--errors", "--overlay", &a, "--overlay", &b]);
    assert_eq!(code, 1, "{stderr}");
    let parts: Vec<&str> = stdout.split("== ").collect();
    assert_eq!(parts.len(), 3, "{stdout}");
    assert!(!parts[0].contains("error"), "{stdout}");
    assert!(parts[1].contains("src/a.rs:1") && !parts[1].contains("src/b.rs:1"), "{stdout}");
    assert!(parts[2].contains("src/b.rs:1") && !parts[2].contains("src/a.rs:1"), "{stdout}");
    let (code, _, stderr) = run(&dir, &["--errors", "--overlay", &none]);
    assert_eq!(code, 2, "{stderr}");
}

#[test]
fn the_options_of_errors_go_with_it() {
    let dir = krate("errors-options", "");
    for args in [&["--target", MAC][..], &["--errors", "--index"], &["--errors", "--layouts", "x"], &["--errors", "--edit", "src/lib.rs"]] {
        assert_eq!(run(&dir, args).0, 2, "{args:?}");
    }
}

/// The lines of `src/lib.rs` where `text` reports `large_enum_variant`, in nagz-hir's format and rustc's.
fn large_enums(text: &str) -> BTreeSet<usize> {
    let mut lines = text.lines();
    let mut found = BTreeSet::new();
    while let Some(line) = lines.next() {
        if line == "warning: large size difference between variants" {
            let at = lines.next().and_then(|l| l.trim_start().strip_prefix("--> src/lib.rs:")).expect("a place");
            found.insert(at.split(':').next().and_then(|n| n.parse().ok()).expect("a line"));
        }
    }
    found
}

/// nagz#32: the lint on the index and real clippy report the same enums of a file with std's types, niches among them, and
/// rustc is asked about those once: not by a second run, nor after an edit, nor for another crate with the same types.
#[test]
fn large_enum_variant_agrees_with_clippy_and_asks_rustc_once() {
    let text = include_str!("large_enum.rs.txt");
    let marked: BTreeSet<usize> = text.lines().enumerate().filter(|(_, l)| l.ends_with("//~")).map(|(n, _)| n + 1).collect();
    let dir = krate("large-enum", text);
    let layouts = dir.join("layouts");
    let args = ["--index", "--layouts", layouts.to_str().expect("UTF-8")];

    let clippy = Command::new(env!("CARGO"))
        .args(["clippy", "--quiet", "--color=never", "--target-dir", "clippy"])
        .current_dir(&dir)
        .output()
        .expect("clippy runs");
    let clippy_said = String::from_utf8_lossy(&clippy.stderr).into_owned();
    assert!(clippy.status.success(), "{clippy_said}");
    assert_eq!(large_enums(&clippy_said), marked, "clippy against the marks");

    let (code, stdout, stderr) = run(&dir, &args);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(large_enums(&stdout), marked, "nagz-hir against the marks: {stderr}");
    assert!(stderr.contains(" 0 unknown; ") && !stderr.contains(" 0 probed "), "{stderr}");

    std::fs::write(dir.join("src/lib.rs"), text.replace("[u8; 200]", "[u8; 210]")).expect("a file");
    let (code, stdout, stderr) = run(&dir, &args);
    assert_eq!(code, 0, "{stderr}");
    assert!(large_enums(&stdout).len() > marked.len(), "{stdout}");
    assert!(stderr.contains(" 0 probed in 0 runs of rustc"), "{stderr}");
}

/// clippy reports an enum that a macro's own definition writes in the macro. The index has no such place, and says so.
#[test]
fn a_large_enum_that_a_macro_writes_is_named() {
    let lib = "macro_rules! m { () => { pub enum E { A([u8; 300]), B } } }\nm!();\n";
    let (code, stdout, stderr) = run(&krate("large-enum-macro", lib), &["--index"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(large_enums(&stdout).is_empty(), "{stdout}");
    assert!(stderr.contains("large_enum_variant: unknown: src/lib.rs:2: it is too large"), "{stderr}");
}

/// A size that isn't known is said, and nothing is reported.
#[test]
fn an_enum_with_a_field_of_unknown_size_is_named_and_not_reported() {
    let lib = "pub struct Mine([u8; 300]);\npub enum E { A(std::sync::Mutex<Mine>), B }\n";
    let (code, stdout, stderr) = run(&krate("large-enum-unknown", lib), &["--index"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(large_enums(&stdout).is_empty(), "{stdout}");
    assert!(stderr.contains("large_enum_variant: unknown: src/lib.rs:2: "), "{stderr}");
}
