//! `nagz --types` against real clippy on a workspace with the shapes that only types tell apart, and each of its exit codes.
//! rustc's standard library source has to be there (`rustup component add rust-src`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const LINTS: [&str; 45] = [
    "clippy::absurd_extreme_comparisons",
    "clippy::approx_constant",
    "clippy::await_holding_lock",
    "clippy::await_holding_refcell_ref",
    "clippy::bad_bit_mask",
    "clippy::chars_last_cmp",
    "clippy::chars_next_cmp",
    "clippy::cmp_null",
    "clippy::default_instead_of_iter_empty",
    "clippy::disallowed_macros",
    "clippy::disallowed_methods",
    "clippy::disallowed_types",
    "clippy::erasing_op",
    "clippy::expect_used",
    "clippy::explicit_write",
    "clippy::identity_op",
    "clippy::impossible_comparisons",
    "clippy::ineffective_bit_mask",
    "clippy::is_digit_ascii_radix",
    "clippy::iter_nth_zero",
    "clippy::iter_skip_zero",
    "clippy::iterator_step_by_zero",
    "clippy::manual_c_str_literals",
    "clippy::manual_map",
    "clippy::manual_range_contains",
    "clippy::map_unwrap_or",
    "clippy::min_max",
    "clippy::modulo_one",
    "clippy::needless_parens_on_range_literals",
    "clippy::out_of_bounds_indexing",
    "clippy::print_literal",
    "clippy::print_with_newline",
    "clippy::println_empty_string",
    "clippy::redundant_comparisons",
    "clippy::repeat_once",
    "clippy::reversed_empty_ranges",
    "clippy::suspicious_splitn",
    "clippy::unneeded_struct_pattern",
    "clippy::unwrap_used",
    "clippy::useless_concat",
    "clippy::write_literal",
    "clippy::write_with_newline",
    "clippy::writeln_empty_string",
    "clippy::zero_divided_by_zero",
    "clippy::zero_ptr",
];

/// A directory under `CARGO_TARGET_TMPDIR`, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("nagz-test-types-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&path).expect("a directory");
        Dir(path.canonicalize().expect("a path"))
    }

    fn write(&self, rel: &str, text: &str) -> &Dir {
        let path = self.0.join(rel);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
        std::fs::write(path, text).expect("a file");
        self
    }

    /// A workspace of one library, with both lints at warn and on in nagz.
    fn library(name: &str, lib: &str) -> Dir {
        let dir = Dir::new(name);
        dir.write("Cargo.toml", &format!("{PACKAGE}\n{LEVELS}")).write("src/lib.rs", lib);
        dir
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

const PACKAGE: &str = "[package]\nname = \"one\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[features]\noff = []\n\n[workspace]\n";
const LEVELS: &str = "[lints.clippy]\nexpect_used = \"warn\"\nunwrap_used = \"warn\"\n\n\
                      [workspace.metadata.nagz]\npreview = [\"clippy::expect_used\", \"clippy::unwrap_used\"]\n";

/// How often each `level: message at file:line:column by lint` is there.
type Findings = BTreeMap<String, usize>;

/// What clippy finds, in any of its builds.
fn clippy(dir: &Dir) -> Findings {
    clippy_with(dir, &["--workspace", "--all-targets"])
}

/// What it finds with these flags of cargo's.
fn clippy_with(dir: &Dir, flags: &[&str]) -> Findings {
    let mut command = Command::new("cargo");
    command.args(["clippy", "--keep-going", "--message-format=json", "--target-dir", "target/clippy"]).args(flags);
    let out = command.current_dir(&dir.0).env_remove("CLIPPY_CONF_DIR").output().expect("cargo runs");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    // Two builds of a target say the same twice; two calls that start together end apart.
    let mut found: BTreeSet<(String, u64)> = BTreeSet::new();
    for line in String::from_utf8(out.stdout).expect("utf-8").lines() {
        let json: serde_json::Value = serde_json::from_str(line).expect("json");
        let message = &json["message"];
        let Some(lint) = message["code"]["code"].as_str().filter(|c| LINTS.contains(c)) else { continue };
        let span = message["spans"].as_array().expect("spans").iter().find(|s| s["is_primary"] == true).expect("a primary span");
        let (level, text) = (message["level"].as_str().expect("a level"), message["message"].as_str().expect("a message"));
        let file = span["file_name"].as_str().expect("a file");
        // What a macro of std's calls is in std, and none of ours (README, "Types").
        if lint == "clippy::disallowed_macros" && file.contains("/library/") {
            continue;
        }
        let place = format!("{level}: {text} at {file}:{}:{} by {lint}", span["line_start"], span["column_start"]);
        found.insert((place, span["byte_end"].as_u64().expect("an end")));
    }
    let mut out = Findings::new();
    for (place, _) in found {
        *out.entry(place).or_default() += 1;
    }
    out
}

fn nagz(out: &Output) -> Findings {
    let mut found = Findings::new();
    for block in String::from_utf8(out.stdout.clone()).expect("utf-8").split("\n\n").filter(|b| !b.is_empty()) {
        let lines: Vec<&str> = block.lines().collect();
        // A reason that `clippy.toml` gives is a line of its own.
        let at = lines.iter().position(|line| line.trim_start().starts_with("--> ")).expect("a place");
        let place = lines[at].trim_start().trim_start_matches("--> ");
        let lint = lines[at + 1].split('`').nth(1).expect("a lint");
        if LINTS.contains(&lint) {
            *found.entry(format!("{} at {place} by {lint}", lines[0])).or_default() += 1;
        }
    }
    found
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The same messages at the same places and levels.
#[test]
fn findings_are_clippys() {
    let dir = Dir::new("parity");
    let members = "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"3\"\n\n[workspace.lints.clippy]\nexpect_used = \"warn\"\nunwrap_used = \"warn\"\n\n\
                   [workspace.metadata.nagz]\npreview = [\"clippy::expect_used\", \"clippy::unwrap_used\"]\n";
    let package = |name: &str, rest: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[lints]\nworkspace = true\n\n{rest}")
    };
    dir.write("Cargo.toml", members);
    dir.write("a/Cargo.toml", &package("a", "[features]\noff = []\n\n[[test]]\nname = \"needs\"\nrequired-features = [\"off\"]\n"));
    dir.write("b/Cargo.toml", &package("b", "[dependencies]\na.path = \"../a\"\n"));
    dir.write("b/clippy.toml", "allow-unwrap-in-tests = true\nallow-expect-in-consts = false\n");
    dir.write("a/src/lib.rs", include_str!("types/a.rs.txt"))
        .write("a/src/part.rs", "\u{feff}pub fn part() -> u8 {\r\n    super::own().value.unwrap()\r\n}\r\n");
    dir.write("a/src/included.rs", "{\n    crate::maybe().unwrap()\n}\n");
    dir.write("a/tests/needs.rs", "#[test]\nfn off() {\n    a::maybe().unwrap();\n}\n");
    dir.write("a/tests/on.rs", "#[test]\nfn on() {\n    a::maybe().unwrap();\n    a::Parser.expect('x');\n}\n");
    dir.write("a/examples/ex.rs", "fn main() {\n    a::fails().expect_err(\"no\");\n}\n");
    dir.write("a/build.rs", "fn main() {\n    std::env::var(\"PATH\").unwrap();\n}\n");
    dir.write("b/src/main.rs", include_str!("types/b.rs.txt"));
    let out = dir.nagz(&["--types"]);
    let (ours, clippys) = (nagz(&out), clippy(&dir));
    assert_eq!(ours, clippys, "{}", stderr(&out));
    assert!(clippys.len() > 40, "{clippys:#?}");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    // Without the types it is another answer: the workspace has what they are for.
    assert_ne!(nagz(&dir.nagz(&[])), clippys);
}

/// The lints that nothing but types answers, on for clippy by default.
const MAPS: &str = "[workspace.metadata.nagz]\npreview = [\"clippy::manual_map\", \"clippy::unneeded_struct_pattern\"]\n";

/// The lines that `text` marks, as `file:line by lint`.
fn marks(file: &str, text: &str) -> BTreeSet<String> {
    let marked = text.lines().enumerate().filter_map(|(i, line)| {
        let (_, mark) = line.split_once("//~")?;
        let up = mark.chars().take_while(|&c| c == '^').count();
        Some(format!("{file}:{} by {}", i + 1 - up, mark[up..].trim()))
    });
    marked.collect()
}

/// `findings` as [`marks`] has them.
fn lines_of(findings: &Findings, file: &str) -> BTreeSet<String> {
    let place = |f: &String| {
        let (at, lint) = f.rsplit_once(" at ")?.1.split_once(" by ")?;
        Some(format!("{} by {lint}", at.rsplit_once(':')?.0))
    };
    findings.keys().filter_map(place).filter(|at| at.starts_with(file)).collect()
}

/// The seeded fixtures of the lints that need types, beside what only another crate and other levels show.
#[test]
fn the_lints_that_need_types_are_clippys() {
    let (map, pattern) =
        (include_str!("../fixtures/seeded/manual_map.rs.txt"), include_str!("../fixtures/seeded/unneeded_struct_pattern.rs.txt"));
    let dir = Dir::new("maps");
    let member = |name: &str, rest: &str| {
        let head = format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n");
        dir.write(&format!("{name}/Cargo.toml"), &format!("{head}{rest}"));
    };
    dir.write("Cargo.toml", &format!("[workspace]\nmembers = [\"a\", \"b\", \"c\", \"d\"]\nresolver = \"3\"\n\n{MAPS}"));
    member("a", "");
    // What a manifest says of the two lints that `manual_map` waits for.
    member("b", "[dependencies]\na.path = \"../a\"\nd.path = \"../d\"\n[lints.clippy]\nmatch_as_ref = \"allow\"\n");
    member("c", "[lints.clippy]\ncomplexity = { level = \"allow\", priority = -1 }\nmatch_as_ref = \"warn\"\n");
    // An attribute's macro gives the item back, and rust-analyzer's text of that has no space between words.
    member("d", "[lib]\nproc-macro = true\n");
    dir.write(
        "d/src/lib.rs",
        "use proc_macro::TokenStream;\n\n#[proc_macro_attribute]\npub fn same(_: TokenStream, item: TokenStream) -> TokenStream {\n    item\n}\n",
    );
    dir.write("a/src/lib.rs", "#![allow(unused, clippy::all)]\npub mod manual_map;\npub mod unneeded_struct_pattern;\npub mod far;\n")
        .write("a/src/manual_map.rs", map)
        .write("a/src/unneeded_struct_pattern.rs", pattern)
        .write("a/src/far.rs", "pub enum Far {\n    Unit,\n    #[non_exhaustive]\n    Later,\n}\n");
    let levels = "#![allow(unused)]\npub fn unit(mut o: Option<String>) {\n    match &mut o {\n        Some(x) => Some(x.clear()),\n        None => None,\n    };\n}\n\n\
                  pub fn as_ref(o: &Option<u8>) {\n    match o {\n        Some(x) => Some(x),\n        None => None,\n    };\n}\n";
    let far = "\npub fn far(f: a::far::Far) {\n    use a::far::Far::*;\n    match f {\n        Unit {} => {}\n        Later { .. } => {}\n    }\n}\n";
    let made = "\npub struct Made;\n\nimpl Made {\n    #[d::same]\n    pub fn map(o: Option<u8>) -> Option<u8> {\n        match o {\n            \
                Some(x) => Some(x + 1),\n            None => None,\n        }\n    }\n}\n";
    dir.write("b/src/lib.rs", &format!("{levels}{far}{made}")).write("c/src/lib.rs", levels);
    let out = dir.nagz(&["--types"]);
    let (ours, clippys) = (nagz(&out), clippy(&dir));
    assert_eq!(ours, clippys, "{}", stderr(&out));
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    for (file, text) in [("a/src/manual_map.rs", map), ("a/src/unneeded_struct_pattern.rs", pattern)] {
        assert_eq!(lines_of(&ours, file), marks(file, text), "{file}");
        assert!(marks(file, text).len() > 15);
    }
    assert_eq!(lines_of(&ours, "b/").len(), 3, "{ours:#?}");
    assert_eq!(lines_of(&ours, "c/").len(), 1, "{ours:#?}");
}

/// A run without the types says that it didn't check them, and one that denies them doesn't pass.
#[test]
fn a_run_without_types_does_not_check_what_needs_them() {
    let lib =
        "pub fn f(o: Option<u8>) -> Option<u8> {\n    match o {\n        Some(x) => Some(x + 1),\n        None {} => None,\n    }\n}\n";
    let dir = Dir::new("untyped");
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{MAPS}")).write("src/lib.rs", lib);
    let out = dir.nagz(&["--preview", "clippy::todo"]);
    assert_eq!((out.status.code(), nagz(&out)), (Some(0), Findings::new()), "{}", stderr(&out));
    let said = "only a run with --types checks `clippy::manual_map` and `clippy::unneeded_struct_pattern`";
    assert!(stderr(&out).contains(said), "{}", stderr(&out));
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{MAPS}\n[lints.clippy]\nmanual_map = \"deny\"\n"));
    let out = dir.nagz(&["--preview", "clippy::todo"]);
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    assert!(stderr(&out).contains("`clippy::manual_map` (needs --types)"), "{}", stderr(&out));
    let out = dir.nagz(&["--types"]);
    assert_eq!((out.status.code(), nagz(&out)), (Some(0), clippy(&dir)), "{}", stderr(&out));
    assert!(!stderr(&out).contains("only a run with --types"), "{}", stderr(&out));
}

/// What looks like a finding of theirs and has no answer: a type or a name that isn't there. Code that only the build without
/// `cfg(test)` has is answered.
#[test]
fn a_shape_without_an_answer_is_said() {
    let map = "match o {\n        Some(x) => Some(x),\n        None => None,\n    };\n";
    let lib = format!(
        "pub fn no_type() {{\n    let o = missing::thing();\n    {map}}}\n\n\
         pub fn no_name(o: Option<u8>) {{\n    if let missing::Name {{}} = o {{}}\n}}\n\n\
         #[cfg(not(test))]\npub fn no_test(o: Option<Option<u8>>) {{\n    {map}    if let None {{}} = o {{}}\n}}\n\n\
         pub fn no_macro(o: Option<u8>) {{\n    missing!({map});\n    missing!(match o);\n}}\n\n\
         #[cfg(not(test))]\npub const fn never(o: Option<u8>) {{\n    {map}}}\n"
    );
    let dir = Dir::new("shapes");
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{MAPS}")).write("src/lib.rs", &lib);
    let out = dir.nagz(&["--types"]);
    let err = stderr(&out);
    assert_eq!((out.status.code(), file_lines(&nagz(&out))), (Some(4), in_lib([15, 19])), "{err}");
    let lines: Vec<&str> = err.lines().filter_map(|l| l.split_once("line ")?.1.split(':').next()).collect();
    assert_eq!(lines, ["3", "10", "23"], "{err}");
}

/// The lints that ask for the value of a constant, which only types answer, on in nagz.
const VALUES: &str = "[workspace.metadata.nagz]\npreview = [\"clippy::erasing_op\", \"clippy::identity_op\", \
                      \"clippy::iterator_step_by_zero\", \"clippy::reversed_empty_ranges\"]\n";

/// Their seeded fixtures, and what macros, other levels and other places of the code make of them.
#[test]
fn the_lints_on_values_are_clippys() {
    let marked = [
        ("erasing_op", include_str!("../fixtures/seeded/erasing_op.rs.txt")),
        ("identity_op", include_str!("../fixtures/seeded/identity_op.rs.txt")),
        ("iterator_step_by_zero", include_str!("../fixtures/seeded/iterator_step_by_zero.rs.txt")),
        ("reversed_empty_ranges", include_str!("../fixtures/seeded/reversed_empty_ranges.rs.txt")),
    ];
    let dir = Dir::new("values");
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{VALUES}"));
    dir.write("src/values.rs", include_str!("types/values.rs.txt")).write("src/reversed.rs", include_str!("types/made/reversed.rs.txt"));
    let mut lib = "#![allow(unused, clippy::all)]\npub mod reversed;\npub mod values;\n".to_owned();
    for (name, text) in marked {
        dir.write(&format!("src/{name}.rs"), text);
        lib += &format!("pub mod {name};\n");
    }
    dir.write("src/lib.rs", &lib);
    let out = dir.nagz(&["--types"]);
    let (ours, clippys) = (nagz(&out), clippy(&dir));
    assert_eq!(places(&ours), places(&clippys), "{}", stderr(&out));
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    for (name, text) in marked {
        let file = format!("src/{name}.rs");
        assert_eq!(lines_of(&ours, &file), marks(&file, text), "{file}");
        assert!(marks(&file, text).len() > 15, "{file}");
    }
    assert!(lines_of(&ours, "src/values.rs").len() > 50 && lines_of(&ours, "src/reversed.rs").len() > 15, "{ours:#?}");
}

/// A value or a type that isn't there, and arguments that no macro takes: what looks like a finding is said, and nothing else is.
#[test]
fn a_value_without_an_answer_is_said() {
    let lib = "pub fn no_type(v: missing::V) {\n    let _ = v + 0;\n    let _ = v * 0;\n    let _ = v.step_by(0);\n    let _ = v + 1;\n}\n\n\
               pub fn no_value() {\n    let _ = 5..missing::END;\n    let _ = 5..missing::end();\n}\n\n\
               pub fn no_macro(x: u8, v: Vec<u8>) {\n    missing!(x + 0);\n    missing!(v.iter().step_by(0));\n    missing!(a, 5..0);\n    \
               missing!(inner!(x * 1));\n    missing!(x + 1, 0..5, v.iter().step_by(1), x..0);\n}\n";
    let dir = Dir::new("values-unknown");
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{VALUES}")).write("src/lib.rs", lib);
    let out = dir.nagz(&["--types"]);
    let err = stderr(&out);
    assert_eq!((out.status.code(), nagz(&out)), (Some(4), Findings::new()), "{err}");
    let lines: BTreeSet<&str> = err.lines().filter_map(|l| l.split_once("line ")?.1.split(':').next()).collect();
    assert_eq!(lines, BTreeSet::from(["2", "3", "4", "9", "14", "15", "16", "17"]), "{err}");
}

/// `out_of_bounds_indexing`, on in nagz.
const BOUNDS: &str = "[workspace.metadata.nagz]\npreview = [\"clippy::out_of_bounds_indexing\"]\n";

/// Its seeded fixture, what macros of each kind make of an index, and a package that wants no such lint in what is constant.
#[test]
fn an_index_out_of_bounds_is_clippys() {
    let marked = include_str!("../fixtures/seeded/out_of_bounds_indexing.rs.txt");
    let dir = Dir::new("bounds");
    let member = |name: &str, rest: &str| {
        let head = format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n");
        dir.write(&format!("{name}/Cargo.toml"), &format!("{head}{rest}"));
    };
    dir.write("Cargo.toml", &format!("[workspace]\nmembers = [\"one\", \"pm\", \"quiet\"]\nresolver = \"3\"\n\n{BOUNDS}"));
    member("one", "[dependencies]\npm.path = \"../pm\"\n");
    member("pm", "[lib]\nproc-macro = true\n");
    member("quiet", "");
    dir.write("one/src/lib.rs", "#![allow(unused, clippy::all)]\npub mod edge;\npub mod seeded;\n")
        .write("one/src/edge.rs", include_str!("types/made/bounds.rs.txt"))
        .write("one/src/seeded.rs", marked)
        .write("pm/src/lib.rs", include_str!("types/bounds_macros.rs.txt"))
        .write("quiet/clippy.toml", "suppress-restriction-lint-in-const = true\n")
        .write("quiet/src/lib.rs", include_str!("types/bounds_const.rs.txt"));
    let out = dir.nagz(&["--types"]);
    let (ours, clippys) = (nagz(&out), clippy(&dir));
    assert_eq!(places(&ours), places(&clippys), "{}", stderr(&out));
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(lines_of(&ours, "one/src/seeded.rs"), marks("one/src/seeded.rs", marked));
    assert!(lines_of(&ours, "one/src/edge.rs").len() > 50 && lines_of(&ours, "quiet/").len() > 2, "{ours:#?}");
}

/// An index into what has no type, by what has no value, and in arguments that no macro takes.
#[test]
fn an_index_without_an_answer_is_said() {
    let lib = "pub fn no_type(v: missing::V, n: usize) {\n    let _ = v[4];\n    let _ = v[n];\n    let _ = &v[0..];\n    let _ = &v[..4];\n}\n\n\
               pub fn no_value(a: [u8; 4], v: Vec<u8>) {\n    let _ = a[missing::END];\n    let _ = v[missing::END];\n}\n\n\
               pub fn no_macro(a: [u8; 4], n: usize) {\n    missing!(a[4]);\n    missing!(&a[..5]);\n    missing!(a[n], &a[0..], &a[..], [4], n);\n}\n";
    let dir = Dir::new("bounds-unknown");
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{BOUNDS}")).write("src/lib.rs", lib);
    let out = dir.nagz(&["--types"]);
    let err = stderr(&out);
    assert_eq!((out.status.code(), nagz(&out)), (Some(4), Findings::new()), "{err}");
    let lines: BTreeSet<&str> = err.lines().filter_map(|l| l.split_once("line ")?.1.split(':').next()).collect();
    assert_eq!(lines, BTreeSet::from(["2", "5", "9", "14", "15"]), "{err}");
}

/// The lints on what is compared with a constant, on in nagz.
const COMPARISONS: &str = "[workspace.metadata.nagz]\npreview = [\"clippy::absurd_extreme_comparisons\", \"clippy::bad_bit_mask\", \
                           \"clippy::ineffective_bit_mask\", \"clippy::manual_range_contains\"]\n";

/// Their seeded fixtures, constants of each kind, and what macros of this crate, of another and of a proc macro make of a comparison.
#[test]
fn the_lints_on_comparisons_are_clippys() {
    let marked = [
        ("absurd_extreme_comparisons", include_str!("../fixtures/seeded/absurd_extreme_comparisons.rs.txt")),
        ("bad_bit_mask", include_str!("../fixtures/seeded/bad_bit_mask.rs.txt")),
        ("ineffective_bit_mask", include_str!("../fixtures/seeded/ineffective_bit_mask.rs.txt")),
        ("manual_range_contains", include_str!("../fixtures/seeded/manual_range_contains.rs.txt")),
    ];
    let dir = Dir::new("comparisons");
    let member = |name: &str, rest: &str| {
        let head = format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n");
        dir.write(&format!("{name}/Cargo.toml"), &format!("{head}{rest}"));
    };
    dir.write("Cargo.toml", &format!("[workspace]\nmembers = [\"far\", \"one\", \"pm\"]\nresolver = \"3\"\n\n{COMPARISONS}"));
    member("far", "");
    member("one", "[dependencies]\nfar.path = \"../far\"\npm.path = \"../pm\"\n");
    member("pm", "[lib]\nproc-macro = true\n");
    let mut lib = "#![allow(unused, clippy::all)]\n#![warn(clippy::absurd_extreme_comparisons, clippy::bad_bit_mask)]\n\
                   #![warn(clippy::ineffective_bit_mask, clippy::manual_range_contains)]\npub mod edge;\npub mod macros;\n"
        .to_owned();
    for (name, text) in marked {
        dir.write(&format!("one/src/{name}.rs"), text);
        lib += &format!("pub mod {name};\n");
    }
    dir.write("one/src/lib.rs", &lib)
        .write("one/src/edge.rs", include_str!("types/comparisons.rs.txt"))
        .write("one/src/macros.rs", include_str!("types/made/comparisons.rs.txt"))
        .write("far/src/lib.rs", include_str!("types/comparisons_far.rs.txt"))
        .write("pm/src/lib.rs", include_str!("types/bounds_macros.rs.txt"));
    let out = dir.nagz(&["--types"]);
    let (ours, clippys) = (nagz(&out), clippy(&dir));
    assert_eq!(places(&ours), places(&clippys), "{}", stderr(&out));
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    for (name, text) in marked {
        let file = format!("one/src/{name}.rs");
        assert_eq!(lines_of(&ours, &file), marks(&file, text), "{file}");
        assert!(marks(&file, text).len() > 10, "{file}");
    }
    assert!(lines_of(&ours, "one/src/edge.rs").len() > 100 && lines_of(&ours, "one/src/macros.rs").len() > 30, "{ours:#?}");
}

/// A comparison of what has no type, with what has no value, and in arguments that no macro takes.
#[test]
fn a_comparison_without_an_answer_is_said() {
    let lib = "pub fn no_type(v: missing::V) {\n    let _ = v < 0;\n    let _ = v & 1 == 2;\n    let _ = v > 0;\n}\n\n\
               pub fn no_value(x: u8) {\n    let _ = x < missing::LOW;\n    let _ = x >= 1 && x < missing::HIGH;\n    \
               let _ = x & missing::MASK == 2;\n    let _ = x < missing::low();\n}\n\n\
               pub fn no_macro(x: u8, y: u8) {\n    missing!(x < 0);\n    missing!(x >= 1 && x < 9);\n    missing!(x & 1 == 2);\n    \
               missing!(x < y, x & 1 == 1, x >= 1 && y < 9);\n}\n";
    let dir = Dir::new("comparisons-unknown");
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{COMPARISONS}")).write("src/lib.rs", lib);
    let out = dir.nagz(&["--types"]);
    let err = stderr(&out);
    assert_eq!((out.status.code(), nagz(&out)), (Some(4), Findings::new()), "{err}");
    let lines: BTreeSet<&str> = err.lines().filter_map(|l| l.split_once("line ")?.1.split(':').next()).collect();
    assert_eq!(lines, BTreeSet::from(["2", "3", "8", "9", "10", "15", "16", "17"]), "{err}");
}

/// The lints on two comparisons of one thing, and on the 0 of an iterator's `skip` and `nth`, on in nagz.
const PAIRS: &str = "[workspace.metadata.nagz]\npreview = [\"clippy::impossible_comparisons\", \"clippy::redundant_comparisons\", \
                     \"clippy::iter_nth_zero\", \"clippy::iter_skip_zero\"]\n";

/// Their seeded fixtures, two expressions of each kind that are the same or aren't, and what macros make of all that.
#[test]
fn the_lints_on_pairs_and_iterators_are_clippys() {
    let marked = [
        ("impossible_comparisons", include_str!("../fixtures/seeded/impossible_comparisons.rs.txt")),
        ("iter_nth_zero", include_str!("../fixtures/seeded/iter_nth_zero.rs.txt")),
        ("iter_skip_zero", include_str!("../fixtures/seeded/iter_skip_zero.rs.txt")),
        ("redundant_comparisons", include_str!("../fixtures/seeded/redundant_comparisons.rs.txt")),
    ];
    let dir = Dir::new("pairs");
    let member = |name: &str, rest: &str| {
        let head = format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n");
        dir.write(&format!("{name}/Cargo.toml"), &format!("{head}{rest}"));
    };
    dir.write("Cargo.toml", &format!("[workspace]\nmembers = [\"far\", \"one\", \"pm\"]\nresolver = \"3\"\n\n{PAIRS}"));
    member("far", "");
    member("one", "[dependencies]\nfar.path = \"../far\"\npm.path = \"../pm\"\n");
    member("pm", "[lib]\nproc-macro = true\n");
    let mut lib = "#![allow(unused, clippy::all)]\n#![warn(clippy::impossible_comparisons, clippy::redundant_comparisons)]\n\
                   #![warn(clippy::iter_nth_zero, clippy::iter_skip_zero)]\npub mod iters;\npub mod macros;\npub mod pairs;\n"
        .to_owned();
    for (name, text) in marked {
        dir.write(&format!("one/src/{name}.rs"), text);
        lib += &format!("pub mod {name};\n");
    }
    dir.write("one/src/lib.rs", &lib)
        .write("one/src/iters.rs", include_str!("types/iters.rs.txt"))
        .write("one/src/macros.rs", include_str!("types/made/pairs.rs.txt"))
        .write("one/src/pairs.rs", include_str!("types/pairs.rs.txt"))
        .write("far/src/lib.rs", include_str!("types/comparisons_far.rs.txt"))
        .write("pm/src/lib.rs", include_str!("types/bounds_macros.rs.txt"));
    let out = dir.nagz(&["--types"]);
    let (ours, clippys) = (nagz(&out), clippy(&dir));
    assert_eq!(places(&ours), places(&clippys), "{}", stderr(&out));
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    for (name, text) in marked {
        let file = format!("one/src/{name}.rs");
        assert_eq!(lines_of(&ours, &file), marks(&file, text), "{file}");
        assert!(marks(&file, text).len() > 9, "{file}");
    }
    for (file, least) in [("iters", 60), ("macros", 30), ("pairs", 100)] {
        assert!(lines_of(&ours, &format!("one/src/{file}.rs")).len() > least, "{file}: {ours:#?}");
    }
}

/// A comparison or a call of what has no type, or with what has no value, two that only a value makes the same, and arguments that no macro
/// takes: what looks like a finding is said, and nothing else is.
#[test]
fn a_pair_without_an_answer_is_said() {
    let lib = "pub fn no_type(v: missing::V) {\n    let _ = v < 1 && v > 2;\n    let _ = v.skip(0);\n    let _ = v.nth(0);\n    \
               let _ = v > 1 && v < 2;\n    let _ = v.skip(1);\n}\n\n\
               pub fn no_value(x: u8, y: u8) {\n    let _ = x < 1 && x < missing::HIGH;\n    let _ = x < 1 && y < missing::HIGH;\n    \
               let _ = x < 1 && x < missing::high();\n}\n\n\
               pub fn no_macro(x: u8, y: u8, v: Vec<u8>) {\n    missing!(x < 1 && x > 2);\n    missing!(x < 1 && 2 > x);\n    \
               missing!(v.iter().skip(0));\n    missing!(a, v.iter().nth(0));\n    \
               missing!(x > 1 && x < 2, x < 1 && y < 2, v.iter().skip(1), v.iter().nth(n));\n}\n\n\
               pub fn lengths(q: *const u8) {\n    \
               let _ = (q as *const [u8; 2] as usize) < 1 && (q as *const [u8; 1 + 1] as usize) < 2;\n    \
               let _ = (q as *const [u8; 2] as usize) < 1 && (q as *const [u8; 3] as usize) < 2;\n}\n";
    let dir = Dir::new("pairs-unknown");
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{PAIRS}")).write("src/lib.rs", lib);
    let out = dir.nagz(&["--types"]);
    let err = stderr(&out);
    assert_eq!((out.status.code(), nagz(&out)), (Some(4), Findings::new()), "{err}");
    let lines: BTreeSet<&str> = err.lines().filter_map(|l| l.split_once("line ")?.1.split(':').next()).collect();
    assert_eq!(lines, BTreeSet::from(["2", "3", "4", "10", "16", "17", "18", "19", "24"]), "{err}");
}

/// The lints on a result that is always the same, and on the number that a method of a string, a slice or a `char` is given, on in nagz.
const RESULTS: &str = "[workspace.metadata.nagz]\npreview = [\"clippy::is_digit_ascii_radix\", \"clippy::min_max\", \
                       \"clippy::repeat_once\", \"clippy::suspicious_splitn\", \"clippy::zero_divided_by_zero\"]\n";

/// Their seeded fixtures, each kind of value, number and receiver, and what macros make of all that.
#[test]
fn the_lints_on_results_and_numbers_are_clippys() {
    let marked = [
        ("is_digit_ascii_radix", include_str!("../fixtures/seeded/is_digit_ascii_radix.rs.txt")),
        ("min_max", include_str!("../fixtures/seeded/min_max.rs.txt")),
        ("repeat_once", include_str!("../fixtures/seeded/repeat_once.rs.txt")),
        ("suspicious_splitn", include_str!("../fixtures/seeded/suspicious_splitn.rs.txt")),
        ("zero_divided_by_zero", include_str!("../fixtures/seeded/zero_divided_by_zero.rs.txt")),
    ];
    let dir = Dir::new("results");
    let member = |name: &str, rest: &str| {
        let head = format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n");
        dir.write(&format!("{name}/Cargo.toml"), &format!("{head}{rest}"));
    };
    let members = "[\"far\", \"far_results\", \"old\", \"one\", \"pm\"]";
    dir.write("Cargo.toml", &format!("[workspace]\nmembers = {members}\nresolver = \"3\"\n\n{RESULTS}"));
    member("far", "");
    member("far_results", "");
    member("one", "[dependencies]\nfar.path = \"../far\"\nfar_results.path = \"../far_results\"\npm.path = \"../pm\"\n");
    member("pm", "[lib]\nproc-macro = true\n");
    // `char::is_ascii_digit` came later than this. The `clippy.toml` of nagz would go before it.
    dir.write("old/Cargo.toml", "[package]\nname = \"old\"\nversion = \"0.0.0\"\nedition = \"2015\"\n")
        .write("old/clippy.toml", "msrv = \"1.23\"\n")
        .write("old/src/lib.rs", "pub fn f(c: char) -> bool {\n    let _ = \"a\".repeat(1);\n    c.is_digit(10)\n}\n");
    let mut lib = "#![allow(unused, clippy::all)]\n#![warn(clippy::is_digit_ascii_radix, clippy::min_max, clippy::repeat_once)]\n\
                   #![warn(clippy::suspicious_splitn, clippy::zero_divided_by_zero)]\npub mod macros;\npub mod results;\npub mod strings;\n"
        .to_owned();
    for (name, text) in marked {
        dir.write(&format!("one/src/{name}.rs"), text);
        lib += &format!("pub mod {name};\n");
    }
    dir.write("one/src/lib.rs", &lib)
        .write("one/src/macros.rs", include_str!("types/made/results.rs.txt"))
        .write("one/src/results.rs", include_str!("types/results.rs.txt"))
        .write("one/src/strings.rs", include_str!("types/strings.rs.txt"))
        .write("far/src/lib.rs", include_str!("types/comparisons_far.rs.txt"))
        .write("far_results/src/lib.rs", include_str!("types/results_far.rs.txt"))
        .write("pm/src/lib.rs", include_str!("types/bounds_macros.rs.txt"));
    let out = dir.nagz(&["--types"]);
    let (ours, clippys) = (nagz(&out), clippy(&dir));
    assert_eq!(places(&ours), places(&clippys), "{}", stderr(&out));
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    for (name, text) in marked {
        let file = format!("one/src/{name}.rs");
        assert_eq!(lines_of(&ours, &file), marks(&file, text), "{file}");
        assert!(marks(&file, text).len() > 9, "{file}");
    }
    for (file, least) in [("macros", 30), ("results", 80), ("strings", 100)] {
        assert!(lines_of(&ours, &format!("one/src/{file}.rs")).len() > least, "{file}: {ours:#?}");
    }
    assert_eq!(lines_of(&ours, "old/").len(), 1, "{ours:#?}");
}

/// A bound or a number that has no value, a receiver without a type, and arguments that no macro takes: what looks like a finding is said, and
/// nothing else is.
#[test]
fn a_result_without_an_answer_is_said() {
    let lib = "use std::cmp::{max, min};\n\n\
               pub fn no_type(v: missing::V) {\n    let _ = v.max(9).min(1);\n    let _ = v.repeat(1);\n    let _ = v.is_digit(10);\n    \
               let _ = v.splitn(0, 'a');\n    let _ = v.max(1).min(9);\n    let _ = v.repeat(2);\n    let _ = v.is_digit(8);\n    \
               let _ = v.splitn(2, 'a');\n}\n\n\
               pub fn no_value(x: u8, s: &str) {\n    let _ = s.splitn(missing::NONE, 'a');\n    let _ = s.repeat(missing::ONCE);\n    \
               let _ = min(1, max(x, missing::high()));\n}\n\n\
               pub fn no_macro(x: u8, s: &str) {\n    missing!(min(1, max(9, x)));\n    missing!(a, x.max(9).min(1));\n    \
               missing!(0.0 / 0.0);\n    missing!(s.repeat(1));\n    missing!('a'.is_digit(16));\n    missing!(s.splitn(0, 'a'));\n    \
               missing!(min(9, max(1, x)), 0.0 / 1.0, s.repeat(2), 'a'.is_digit(8), s.splitn(2, 'a'), f(1, g(9, x)));\n}\n";
    let dir = Dir::new("results-unknown");
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{RESULTS}")).write("src/lib.rs", lib);
    let out = dir.nagz(&["--types"]);
    let err = stderr(&out);
    assert_eq!((out.status.code(), nagz(&out)), (Some(4), Findings::new()), "{err}");
    let lines: BTreeSet<&str> = err.lines().filter_map(|l| l.split_once("line ")?.1.split(':').next()).collect();
    assert_eq!(lines, BTreeSet::from(["4", "5", "6", "7", "15", "16", "21", "22", "23", "24", "25", "26"]), "{err}");
}

/// The lints on what a future keeps, which only types answer, on in nagz.
const AWAITS: &str = "[workspace.metadata.nagz]\npreview = [\"clippy::await_holding_lock\", \"clippy::await_holding_refcell_ref\"]\n";

/// Their seeded fixtures, and more bodies in two editions: the scopes of temporaries differ. A `format!` has those of std's in both.
#[test]
fn the_lints_on_awaits_are_clippys() {
    let marked = [
        ("await_holding_lock", include_str!("../fixtures/seeded/await_holding_lock.rs.txt")),
        ("await_holding_refcell_ref", include_str!("../fixtures/seeded/await_holding_refcell_ref.rs.txt")),
    ];
    let dir = Dir::new("awaits");
    dir.write("Cargo.toml", &format!("[workspace]\nmembers = [\"new\", \"old\"]\nresolver = \"3\"\n\n{AWAITS}"));
    let mut lib = "#![allow(unused, let_underscore_lock, clippy::all)]\n\
                   #![warn(clippy::await_holding_lock, clippy::await_holding_refcell_ref)]\npub mod awaits;\n"
        .to_owned();
    for (name, edition) in [("old", "2021"), ("new", "2024")] {
        dir.write(&format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"{edition}\"\n"));
        dir.write(&format!("{name}/src/awaits.rs"), include_str!("types/awaits.rs.txt")).write(&format!("{name}/src/lib.rs"), &lib);
    }
    for (name, text) in marked {
        dir.write(&format!("new/src/{name}.rs"), text);
        lib += &format!("pub mod {name};\n");
    }
    dir.write("new/src/lib.rs", &lib);
    let out = dir.nagz(&["--types"]);
    let (ours, clippys) = (nagz(&out), clippy(&dir));
    assert_eq!(places(&ours), places(&clippys), "{}", stderr(&out));
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    for (name, text) in marked {
        let file = format!("new/src/{name}.rs");
        assert_eq!(lines_of(&ours, &file), marks(&file, text), "{file}");
    }
    let (old, new) = (lines_of(&ours, "old/src/awaits.rs"), lines_of(&ours, "new/src/awaits.rs"));
    assert!(new.len() > 60 && old.len() > new.len(), "{ours:#?}");
}

/// A value without a type that is kept over an `.await`, and an `.await` in a macro that isn't there.
#[test]
fn what_a_future_keeps_without_an_answer_is_said() {
    let lib = "async fn wait() {}\n\n\
               pub async fn kept() {\n    let g = missing::lock();\n    wait().await;\n}\n\n\
               pub async fn gone() {\n    let g = missing::lock();\n    drop(g);\n    wait().await;\n}\n\n\
               pub async fn no_macro() {\n    missing!(wait().await);\n    missing!(await);\n}\n";
    let dir = Dir::new("awaits-unknown");
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{AWAITS}")).write("src/lib.rs", lib);
    let out = dir.nagz(&["--types"]);
    let err = stderr(&out);
    assert_eq!((out.status.code(), nagz(&out)), (Some(4), Findings::new()), "{err}");
    let lines: BTreeSet<&str> = err.lines().filter_map(|l| l.split_once("line ")?.1.split(':').next()).collect();
    assert_eq!(lines, BTreeSet::from(["4", "15"]), "{err}");
}

/// What a table of the root says to have the lints on remainders and comparisons on in nagz.
const COMPARED: &str =
    "[workspace.metadata.nagz]\npreview = [\"clippy::chars_last_cmp\", \"clippy::chars_next_cmp\", \"clippy::modulo_one\"]\n";

/// A divisor that only its value says is 1 or -1, and a `str` that only its type says is one.
#[test]
fn remainders_and_comparisons_are_clippys() {
    let dir = Dir::new("compared");
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{COMPARED}")).write("src/lib.rs", include_str!("types/c.rs.txt"));
    let out = dir.nagz(&["--types"]);
    let (ours, clippys) = (nagz(&out), clippy(&dir));
    assert_eq!(ours, clippys, "{}", stderr(&out));
    assert!(clippys.len() > 60, "{}: {clippys:#?}", clippys.len());
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    // The syntax alone has fewer, and none that clippy hasn't.
    let without = nagz(&dir.nagz(&[]));
    assert!(without.len() < clippys.len() && without.keys().all(|f| clippys.contains_key(f)), "{without:#?}");
}

/// What a table of the root says to have the lints on in nagz that see what macros make.
const MADE: &str = "[workspace.metadata.nagz]\npreview = [\"clippy::approx_constant\", \"clippy::cmp_null\", \
                    \"clippy::default_instead_of_iter_empty\", \"clippy::modulo_one\", \
                    \"clippy::needless_parens_on_range_literals\", \"clippy::zero_ptr\"]\n";

/// What a macro's definition writes, and what one that isn't std's makes of its arguments.
#[test]
fn what_macros_make_is_clippys() {
    let dir = Dir::new("made");
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{MADE}"));
    dir.write("src/lib.rs", "pub mod bodies;\npub mod forms;\npub mod items;\npub mod places;\n");
    dir.write("src/bodies.rs", include_str!("types/made/bodies.rs.txt")).write("src/forms.rs", include_str!("types/made/forms.rs.txt"));
    dir.write("src/items.rs", include_str!("types/made/items.rs.txt")).write("src/places.rs", include_str!("types/made/places.rs.txt"));
    let out = dir.nagz(&["--types"]);
    let (ours, clippys) = (nagz(&out), clippy(&dir));
    assert_eq!(places(&ours), places(&clippys), "{}", stderr(&out));
    assert!(clippys.len() > 120, "{}: {clippys:#?}", clippys.len());
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let without = nagz(&dir.nagz(&[]));
    assert!(without.len() < clippys.len() / 2 && without.keys().all(|f| clippys.contains_key(f)), "{without:#?}");
}

/// Nagz has the findings that clippy has on `dir`, `least` or more of them, and an answer for everything.
fn is_clippys(dir: &Dir, least: usize) {
    let out = dir.nagz(&["--types"]);
    let (ours, clippys) = (nagz(&out), clippy(dir));
    assert_eq!(places(&ours), places(&clippys), "{}", stderr(&out));
    assert!(clippys.len() >= least, "{}: {clippys:#?}", clippys.len());
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

/// The levels that the crates below need: some of the lints are errors by default, and `unwrap` in a constant is allowed.
const ALL_WARN: &str =
    "[lints.clippy]\napprox_constant = \"warn\"\nexpect_used = \"warn\"\nmodulo_one = \"warn\"\nunwrap_used = \"warn\"\n\n";
const IN_CONSTS: &str = "allow-expect-in-consts = false\nallow-unwrap-in-consts = false\n";

/// A range's bound that is all a macro's call, and constants in the types of items.
#[test]
fn bounds_and_types_that_macros_make_are_clippys() {
    let dir = Dir::new("made-heads");
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{ALL_WARN}{}", all_on())).write("clippy.toml", IN_CONSTS);
    dir.write("src/lib.rs", "#![allow(unused)]\npub mod heads;\npub mod ranges;\n");
    dir.write("src/heads.rs", include_str!("types/made/heads.rs.txt")).write("src/ranges.rs", include_str!("types/made/ranges.rs.txt"));
    is_clippys(&dir, 45);
}

/// What a `not(test)` keeps from the build with `cfg(test)`: calls, definitions, a `use`, modules, and another file for one.
#[test]
fn what_only_the_build_without_test_has_is_clippys() {
    let dir = Dir::new("made-builds");
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{ALL_WARN}{}", all_on()));
    dir.write("src/builds.rs", include_str!("types/made/builds.rs.txt"));
    // A module that a macro was given.
    let given = "macro_rules! give {\n    ($($t:tt)*) => { $($t)* };\n}\n";
    dir.write("src/lib.rs", &format!("#![allow(unused)]\n{given}pub mod builds;\ngive! {{\n    #[cfg(not(test))]\n    pub mod far;\n}}\n"));
    dir.write("src/far.rs", &format!("{given}pub fn f(x: u8) {{\n    give!(x % 1);\n    let _ = 3 % 1;\n}}\n"));
    dir.write("src/builds/real.rs", "pub fn r() {\n    let _ = 2 % 1;\n}\n");
    dir.write("src/fake.rs", "pub fn r() {\n    let _ = 12 % 1;\n}\n");
    // A test's crate has the library without `cfg(test)`.
    dir.write("tests/it.rs", "#[test]\nfn it() {\n    one::builds::only(1);\n    let _ = 3 % 1;\n}\n");
    is_clippys(&dir, 20);
}

/// A macro of a crate that isn't in the directory is reported where it is defined, and std's aren't.
#[test]
fn macros_defined_outside_of_the_directory_are_clippys() {
    let dir = Dir::new("made-outside");
    let head = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\n[workspace]\n\n");
    dir.write("out/Cargo.toml", &head("out")).write("out/src/lib.rs", include_str!("types/made/outside.rs.txt"));
    dir.write("in/Cargo.toml", &format!("{}[dependencies]\nout.path = \"../out\"\n\n{ALL_WARN}{}", head("in"), all_on()));
    dir.write("in/src/lib.rs", include_str!("types/made/calls_outside.rs.txt"));
    let inner = Dir(dir.0.join("in"));
    is_clippys(&inner, 30);
    let found = nagz(&inner.nagz(&["--types"]));
    let outside = format!(" at {}:", dir.0.join("out/src/lib.rs").display());
    assert!(found.keys().filter(|f| f.contains(&outside)).count() > 8, "{found:#?}");
}

/// A table of the root that has every lint of [`LINTS`] on in nagz.
fn all_on() -> String {
    format!("[workspace.metadata.nagz]\npreview = {LINTS:?}\n")
}

/// The lints on calls: those on `print!` and `write!`, `explicit_write`, `manual_c_str_literals` and `useless_concat`.
#[test]
fn calls_that_macros_make_are_clippys() {
    let dir = Dir::new("made-calls");
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{}", all_on()));
    dir.write("src/lib.rs", "pub mod parens;\npub mod prints;\npub mod texts;\npub mod writes;\n");
    dir.write("src/parens.rs", include_str!("types/made/parens.rs.txt")).write("src/prints.rs", include_str!("types/made/prints.rs.txt"));
    dir.write("src/texts.rs", include_str!("types/made/texts.rs.txt")).write("src/writes.rs", include_str!("types/made/writes.rs.txt"));
    let out = dir.nagz(&["--types"]);
    let (ours, clippys) = (nagz(&out), clippy(&dir));
    assert_eq!(places(&ours), places(&clippys), "{}", stderr(&out));
    assert!(clippys.len() > 180, "{}: {clippys:#?}", clippys.len());
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let without = nagz(&dir.nagz(&[]));
    // `unwrap` has another message there.
    let mut calls = without.keys().filter(|f| !f.ends_with("clippy::unwrap_used"));
    assert!(calls.all(|f| clippys.contains_key(f)), "{without:#?}");
    // It has those that a call of the file's own macros gives, and none of what a definition or another crate's macro makes.
    assert!(without.len() < clippys.len() / 2, "{} of {}: {without:#?}", without.len(), clippys.len());
}

/// The same with the macros in other crates, one of them of proc macros, and with an edition that has no `c".."`.
#[test]
fn calls_that_macros_of_other_crates_make_are_clippys() {
    let dir = Dir::new("made-calls-elsewhere");
    dir.write("Cargo.toml", &format!("[workspace]\nmembers = [\"a\", \"b\", \"c\", \"d\"]\nresolver = \"3\"\n\n{}", all_on()));
    // Not the one of nagz, whose `msrv` goes before a package's.
    dir.write("clippy.toml", "");
    let member = |name: &str, edition: &str, rest: &str, lib: &str| {
        let head = format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"{edition}\"\n");
        dir.write(&format!("{name}/Cargo.toml"), &format!("{head}{rest}")).write(&format!("{name}/src/lib.rs"), lib);
    };
    let depends = "[dependencies]\na.path = \"../a\"\nd.path = \"../d\"\n";
    member("a", "2021", "", include_str!("types/made/macros.rs.txt"));
    member("b", "2024", depends, include_str!("types/made/crates.rs.txt"));
    member("c", "2018", depends, include_str!("types/made/old_edition.rs.txt"));
    member("d", "2024", "[lib]\nproc-macro = true\n", include_str!("types/made/proc_macros.rs.txt"));
    let out = dir.nagz(&["--types"]);
    let (ours, clippys) = (nagz(&out), clippy(&dir));
    assert_eq!(places(&ours), places(&clippys), "{}", stderr(&out));
    assert!(clippys.len() > 70, "{}: {clippys:#?}", clippys.len());
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

/// A workspace of the code `lib` and of the proc macros `m` that it calls, with `levels`.
fn with_proc_macros(name: &str, levels: &str, lib: &str) -> Dir {
    let dir = Dir::new(name);
    let head = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n");
    dir.write("Cargo.toml", &format!("{}[workspace]\n\n[dependencies]\nm.path = \"m\"\n\n{levels}", head("a")));
    dir.write("m/Cargo.toml", &format!("{}[lib]\nproc-macro = true\n", head("m")));
    dir.write("m/src/lib.rs", include_str!("types/made/placed_macros.rs.txt")).write("src/lib.rs", lib);
    dir
}

/// A proc macro says where each token is that it writes: at its call, or at what it was given, by names of its own or by those there. The
/// levels are those of the call, whatever is at the place.
#[test]
fn what_proc_macros_put_in_a_place_is_clippys() {
    let warn = LINTS.map(|lint| format!("{} = \"warn\"\n", lint.trim_start_matches("clippy::"))).concat();
    let levels = format!("[lints.clippy]\neq_op = \"allow\"\n{warn}\n{}", all_on());
    let dir = with_proc_macros("placed", &levels, include_str!("types/made/placed.rs.txt"));
    dir.write(
        "clippy.toml",
        "disallowed-methods = [\"std::option::Option::unwrap\"]\ndisallowed-types = [\"std::iter::Empty\"]\ndisallowed-macros = [\"std::println\"]\n",
    );
    is_clippys(&dir, 150);
}

/// No text of the workspace's has what the macro writes, and one lint is on: the name of the macro has the body read.
#[test]
fn what_a_proc_macro_alone_writes_is_seen_without_a_list() {
    let levels = "[lints.clippy]\nexpect_used = \"warn\"\nidentity_op = \"allow\"\nzero_ptr = \"allow\"\n\n[workspace.metadata.nagz]\npreview = [\"clippy::expect_used\"]\n";
    let dir = with_proc_macros("placed-alone", levels, "pub fn f(x: u8) {\n    m::one!(x);\n}\n");
    is_clippys(&dir, 1);
    dir.write("src/lib.rs", "pub fn f() {\n    #[m::run]\n    fn g() {\n        drop((1, 2));\n    }\n}\n");
    is_clippys(&dir, 1);
}

/// The same where the `macro_rules!` that calls the proc macro is of a crate outside of the workspace, whose bodies nobody reads.
#[test]
fn what_a_proc_macro_writes_by_a_dependency_s_macro_is_seen_without_a_list() {
    let dir = Dir::new("placed-by-another");
    let head = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[workspace]\n\n");
    dir.write("m/Cargo.toml", &format!("{}[lib]\nproc-macro = true\n", head("m")));
    dir.write("m/src/lib.rs", include_str!("types/made/placed_macros.rs.txt"));
    dir.write("dep/Cargo.toml", &format!("{}[dependencies]\nm.path = \"../m\"\n", head("dep")));
    let through = "pub use m;\n#[macro_export]\nmacro_rules! through {\n    ($($t:tt)*) => { $crate::m::unwrap_at!($($t)*) };\n}\n";
    dir.write("dep/src/lib.rs", through);
    let levels = "[lints.clippy]\nunwrap_used = \"warn\"\n\n[workspace.metadata.nagz]\npreview = [\"clippy::unwrap_used\"]\n";
    dir.write("in/Cargo.toml", &format!("{}[dependencies]\ndep.path = \"../dep\"\n\n{levels}", head("in")));
    dir.write("in/src/lib.rs", "pub fn f(o: Option<u8>) {\n    dep::through!(o);\n}\n");
    is_clippys(&Dir(dir.0.join("in")), 1);
}

/// A pattern at the call has its path at the macro's function for rust-analyzer: the call is around the same offsets of another file.
#[test]
fn a_pattern_at_a_call_isn_t_compared_with_the_macro_s_file() {
    let levels = "[lints.clippy]\nunneeded_struct_pattern = \"warn\"\n\n[workspace.metadata.nagz]\npreview = [\"clippy::unneeded_struct_pattern\"]\n";
    let lib = format!("pub fn f(x: u8) {{\n    m::none! {{ x {} }}\n}}\n", " ".repeat(2000));
    let dir = with_proc_macros("placed-pattern", levels, &lib);
    let none = "use proc_macro::{Group, Span, TokenStream, TokenTree};\n\
                fn put(ts: TokenStream, span: Span) -> TokenStream {\n    ts.into_iter().map(|t| match t {\n        \
                TokenTree::Group(g) => { let mut n = Group::new(g.delimiter(), put(g.stream(), span)); n.set_span(span); TokenTree::Group(n) }\n        \
                mut t => { t.set_span(span); t }\n    }).collect()\n}\n\
                #[proc_macro]\npub fn none(i: TokenStream) -> TokenStream {\n    \
                let span = Span::call_site().resolved_at(i.into_iter().next().unwrap().span());\n    \
                put(\"match Some(1) { None {} => {} _ => {} }\".parse().unwrap(), span)\n}\n";
    dir.write("m/src/lib.rs", none);
    is_clippys(&dir, 0);
}

/// What came by a `$e:expr` is a group for a proc macro, and rustc has that in the definition. rust-analyzer says that it is where the tokens in it
/// are, so there is no answer for what is put there, and that is said where the lint is on.
#[test]
fn what_a_proc_macro_puts_at_a_group_is_said() {
    let lib = "macro_rules! through {\n    ($e:expr) => { m::unwrap_at!($e) };\n}\npub fn f(o: Option<u8>) {\n    through!(o);\n}\n\
               #[allow(clippy::unwrap_used)]\npub fn g(o: Option<u8>) {\n    through!(o);\n}\n";
    let levels = "[lints.clippy]\nunwrap_used = \"warn\"\n\n[workspace.metadata.nagz]\npreview = [\"clippy::unwrap_used\"]\n";
    let dir = with_proc_macros("placed-group", levels, lib);
    let out = dir.nagz(&["--types"]);
    let err = stderr(&out);
    assert_eq!((out.status.code(), nagz(&out), clippy(&dir)), (Some(4), Findings::new(), Findings::new()), "{err}");
    let lines: Vec<&str> = err.lines().filter_map(|l| l.split_once("line ")?.1.split(':').next()).collect();
    assert_eq!(lines, ["5"], "{err}");
}

/// A call that a macro that can't be expanded was given has no answer, and one that only a build without `cfg(test)` gives a macro has a
/// finding; one that no lint has something to say of needs none.
#[test]
fn a_call_in_arguments_without_an_answer_is_said() {
    let calls = [
        "println!(\"\")",
        "print!(\"{}\", \"a\")",
        "write!(o, \"a\\n\")",
        "concat!(\"a\")",
        "writeln!(stderr(), \"a\").unwrap()",
        "stdout().write_fmt(format_args!(\"a\")).unwrap()",
        "b\"a\\0\".as_ptr()",
        "CStr::from_bytes_with_nul(b\"a\\0\")",
    ];
    let quiet =
        ["println!(\"a\")", "print!()", "concat!(\"a\", \"b\")", "writeln!(o, \"a\").unwrap()", "stdout()", "b\"a\".as_ptr()", "print"];
    let body = |name: &str| {
        let call = |c: &&str| format!("    {name}!({c});\n");
        calls.iter().map(call).chain(quiet.iter().map(call)).collect::<String>()
    };
    let lib = format!(
        "#![allow(unused)]\nuse std::{{ffi::CStr, io::{{Write, stderr, stdout}}}};\n{SAME}\
         pub fn unknown(o: &mut String) {{\n{}}}\n#[cfg(not(test))]\npub fn no_test(o: &mut Vec<u8>) {{\n{}}}\n",
        body("missing"),
        body("same")
    );
    let dir = Dir::new("made-calls-gaps");
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{}", all_on())).write("src/lib.rs", &lib);
    let out = dir.nagz(&["--types"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(4), "{err}");
    let lines: BTreeSet<usize> = err.lines().filter_map(|l| l.split_once("line ")?.1.split(':').next()?.parse().ok()).collect();
    let first = |name: &str| 1 + lib.lines().position(|l| l.contains(&format!(" {name}!("))).expect("a call");
    let calls_of = |name: &str| first(name)..first(name) + calls.len();
    assert_eq!(lines, calls_of("missing").collect(), "{err}");
    assert_eq!(file_lines(&nagz(&out)), in_lib(calls_of("same")), "{err}");
}

/// Each of the lints on calls alone: another may have the body read for its own reasons.
#[test]
fn a_call_is_seen_with_its_lint_alone() {
    let io = "use std::io::Write;\n";
    let shape = |name: &'static str, code: String| [(name, code)];
    seen_alone(
        "println_empty_string",
        &shape("a renamed macro", format!("use std::println as p;\n{SAME}pub fn f() {{\n    same!(p!(\"\"));\n}}\n")),
    );
    seen_alone(
        "explicit_write",
        &shape(
            "the unwrap in a definition",
            format!(
                "{io}macro_rules! m {{\n    ($e:expr) => {{ $e.unwrap() }};\n}}\npub fn f() {{\n    m!(writeln!(std::io::stderr(), \"a\"));\n}}\n"
            ),
        ),
    );
    seen_alone(
        "useless_concat",
        &shape("a definition", "macro_rules! m {\n    () => { concat!(\"a\") };\n}\npub fn f() {\n    m!();\n}\n".to_owned()),
    );
    seen_alone(
        "manual_c_str_literals",
        &shape(
            "a pointer",
            format!("{SAME}pub fn f() {{\n    let _ = unsafe {{ std::ffi::CStr::from_ptr(same!(b\"a\\0\".as_ptr().cast())) }};\n}}\n"),
        ),
    );
}

/// The `file:line`s of `found`.
fn file_lines(found: &Findings) -> BTreeSet<String> {
    let place = |f: &String| Some(f.rsplit_once(" at ")?.1.splitn(3, ':').take(2).collect::<Vec<_>>().join(":"));
    found.keys().filter_map(place).collect()
}

/// `lines` of `src/lib.rs`, as [`file_lines`] has them.
fn in_lib(lines: impl IntoIterator<Item = usize>) -> BTreeSet<String> {
    lines.into_iter().map(|line| format!("src/lib.rs:{line}")).collect()
}

fn places(found: &Findings) -> Vec<&String> {
    found.keys().collect()
}

/// A macro of another crate of the workspace is reported where it is defined, at the levels of the crate that calls it, but for
/// `zero_ptr`; and the crate's `msrv` and `no_std` count.
#[test]
fn a_macro_of_another_crate_is_at_its_callers_levels() {
    let dir = Dir::new("made-elsewhere");
    dir.write("Cargo.toml", &format!("[workspace]\nmembers = [\"a\", \"b\", \"c\"]\nresolver = \"3\"\n\n{MADE}"));
    // Not the one of nagz, whose `msrv` goes before a package's.
    dir.write("clippy.toml", "");
    let package = |name: &str, rest: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2021\"\n{rest}");
    let depends = "\n[dependencies]\na.path = \"../a\"\n";
    dir.write("a/Cargo.toml", &package("a", ""));
    dir.write("b/Cargo.toml", &package("b", depends));
    dir.write("c/Cargo.toml", &package("c", &format!("rust-version = \"1.60\"\n{depends}")));
    dir.write(
        "a/src/lib.rs",
        "#![allow(clippy::all)]\n\
         #[macro_export]\nmacro_rules! rem {\n    ($x:expr) => { $x % 1 };\n}\n\
         #[macro_export]\nmacro_rules! gamma {\n    () => { 0.5772156 };\n}\n\
         #[macro_export]\nmacro_rules! pi {\n    () => { 3.14159 };\n}\n\
         #[macro_export]\nmacro_rules! zero {\n    () => { 0 as *const u8 };\n}\n\
         #[macro_export]\nmacro_rules! empty {\n    () => { core::iter::Empty::<u8>::default() };\n}\n\
         #[macro_export]\nmacro_rules! same {\n    ($($t:tt)*) => { $($t)* };\n}\n\
         pub fn quiet(x: u32) -> u32 {\n    rem!(x)\n}\n",
    );
    dir.write(
        "b/src/lib.rs",
        "#![no_std]\n#![allow(clippy::all)]\n#![warn(clippy::approx_constant, clippy::default_instead_of_iter_empty, clippy::modulo_one, clippy::zero_ptr)]\n\
         pub fn f(x: u32) {\n    let _ = a::rem!(x);\n    let _ = a::gamma!();\n    let _ = a::pi!();\n    let _ = a::zero!();\n    \
         let _ = a::empty!();\n    let _ = a::same!(0 as *mut u8);\n}\n",
    );
    dir.write(
        "c/src/lib.rs",
        "#![allow(clippy::all)]\n#![deny(clippy::modulo_one)]\n#![warn(clippy::approx_constant)]\n\
         #[allow(clippy::modulo_one)]\npub fn quiet(x: u32) -> u32 {\n    a::rem!(x)\n}\n\
         pub fn f() {\n    let _ = a::same!(0.5772156);\n    let _ = a::same!(3.14159);\n}\n",
    );
    let out = dir.nagz(&["--types"]);
    let (ours, clippys) = (nagz(&out), clippy(&dir));
    assert_eq!(places(&ours), places(&clippys), "{}", stderr(&out));
    assert_eq!(ours.len(), 6, "{ours:#?}");
    assert!(ours.keys().any(|f| f.contains("a/src/lib.rs")) && ours.keys().any(|f| f.contains("`core::iter::empty()`")), "{ours:#?}");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

/// What a macro that can't be expanded was given has no answer, and what only a build without `cfg(test)` gives one has; other calls
/// need none.
#[test]
fn what_a_macro_was_given_without_an_answer_is_said() {
    let lib = "#![warn(clippy::approx_constant, clippy::cmp_null, clippy::zero_ptr)]\n\
               macro_rules! same {\n    ($($t:tt)*) => { $($t)* };\n}\n\
               pub fn f() {\n    missing!(3.14159);\n    missing!(1.5, x as u8, a..b);\n    missing!(0 as *const u8);\n}\n\
               #[cfg(not(test))]\npub fn g(p: *const u8) {\n    same!(3.14159);\n    same!(p == std::ptr::null());\n    same!(1.5);\n    \
               let _ = 2.5;\n}\n\
               #[cfg(not(test))]\n#[allow(clippy::approx_constant)]\npub fn h() {\n    same!(3.14159);\n}\n";
    let dir = Dir::new("made-gaps");
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{MADE}")).write("src/lib.rs", lib);
    let out = dir.nagz(&["--types"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(4), "{err}");
    let lines: Vec<&str> = err.lines().filter_map(|l| l.split_once("line ")).filter_map(|(_, l)| l.split(':').next()).collect();
    assert_eq!(lines, ["6", "8"], "{err}");
    assert_eq!(file_lines(&nagz(&out)), in_lib([12, 13]), "{err}");
}

/// A workspace with `code` and `lint` alone on.
fn alone(name: &str, lint: &str, code: &str) -> Dir {
    let dir = Dir::new(name);
    dir.write("Cargo.toml", &format!("{PACKAGE}\n[workspace.metadata.nagz]\npreview = [\"clippy::{lint}\"]\n"));
    dir.write("src/lib.rs", &format!("#![allow(clippy::all)]\n#![warn(clippy::{lint})]\n{code}"));
    dir
}

/// Each of `shapes`, a name and its code, has one finding of `lint`. Each is in a workspace of its own, with the one lint on: another
/// lint or shape may have the body read for its own reasons.
fn seen_alone(lint: &str, shapes: &[(&str, String)]) {
    let mut missed = Vec::new();
    for (i, (shape, code)) in shapes.iter().enumerate() {
        let dir = alone(&format!("alone-{lint}-{i}"), lint, code);
        let out = dir.nagz(&["--types"]);
        let clippys = clippy(&dir);
        assert_eq!(clippys.len(), 1, "{shape}: {clippys:#?}");
        if (out.status.code(), places(&nagz(&out))) != (Some(0), places(&clippys)) {
            missed.push(format!("{shape}: {:?} {}", nagz(&out), stderr(&out)));
        }
    }
    assert!(missed.is_empty(), "{missed:#?}");
}

/// A macro that gives its arguments back.
const SAME: &str = "macro_rules! same {\n    ($($t:tt)*) => { $($t)* };\n}\n";

/// A number is seen beside whatever is written next to it.
#[test]
fn a_number_is_seen_with_its_lint_alone() {
    let shapes = [
        (
            "a method on the number",
            "macro_rules! m {\n    () => { 3.14159_f64.sqrt() };\n}\npub fn f() {\n    let _ = m!();\n}\n".to_owned(),
        ),
        ("the end of a range", "macro_rules! m {\n    () => { 0.0..3.14159 };\n}\npub fn f() {\n    let _ = m!();\n}\n".to_owned()),
        ("a method in the arguments", format!("{SAME}pub fn f() {{\n    let _ = same!(3.14159_f64.sqrt());\n}}\n")),
        ("a range in the arguments", format!("{SAME}pub fn f() {{\n    let _ = same!(0.0..3.14159);\n}}\n")),
        (
            "after a keyword, in an item",
            "macro_rules! m {\n    ($n:ident) => { pub fn $n() -> f64 { return 3.14159; } };\n}\nm!(f);\n".to_owned(),
        ),
    ];
    seen_alone("approx_constant", &shapes);
}

/// A `null` is seen by the name that a `use` gives it.
#[test]
fn a_renamed_null_is_seen_with_its_lint_alone() {
    let null = "use std::ptr::null as nil;\n";
    let shapes = [
        ("a renamed null", format!("{null}{SAME}pub fn f(p: *const u8) {{\n    let _ = same!(p == nil());\n}}\n")),
        ("a renamed null, with !=", format!("{null}{SAME}pub fn f(p: *const u8) {{\n    let _ = same!(p != nil());\n}}\n")),
        (
            "a renamed null, in an item",
            format!("{null}macro_rules! m {{\n    ($n:ident) => {{ pub fn $n(p: *const u8) -> bool {{ p == nil() }} }};\n}}\nm!(f);\n"),
        ),
    ];
    seen_alone("cmp_null", &shapes);
}

/// So is what only a build without `cfg(test)` gives a macro.
#[test]
fn a_number_without_test_is_seen_with_its_lint_alone() {
    let code = format!("{SAME}#[cfg(not(test))]\npub fn f() {{\n    let _ = same!(3.14159_f64.sqrt());\n}}\n");
    seen_alone("approx_constant", &[("under not(test)", code)]);
}

/// A constant and a string that aren't there have no answer, and what the build with `cfg(test)` hasn't has one; a divisor and a string
/// that can't be what the lints are about need none.
#[test]
fn a_remainder_or_comparison_without_an_answer_is_said() {
    let lib = "#![warn(clippy::chars_next_cmp, clippy::modulo_one)]\n\
               pub fn no_value(x: u32) -> u32 {\n    x % missing::ONE\n}\n\
               pub fn no_type() -> bool {\n    missing::text().chars().next() == Some('a')\n}\n\
               #[cfg(not(test))]\npub fn off(x: u32, y: u32, s: &str) -> bool {\n    let one = x % y;\n    let two = x % 2 + y % x.pow(2);\n    \
               x % crate::ONE;\n    s.chars().next() == None;\n    s.chars().next() == Some('a')\n}\n\
               #[cfg(not(test))]\npub fn in_macro(x: u32, s: &str) {\n    println!(\"{}%\", x % 2);\n    println!(\"{}\", x % crate::ONE);\n    \
               println!(\"{}\", s.chars().next() == Some('a'));\n}\n\
               pub const ONE: u32 = 1;\npub struct A {\n    pub a: [u8; 1 % ONE as usize],\n    pub b: [u8; 1 % LENGTH],\n}\n\
               pub const LENGTH: usize = 1;\n\
               #[cfg(not(test))]\npub fn matched(x: u32) -> u32 {\n    match x {\n        ONE => 0,\n        x => x % ONE,\n    }\n}\n";
    let dir = Dir::new("compared-gaps");
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{COMPARED}")).write("src/lib.rs", lib);
    let out = dir.nagz(&["--types"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(4), "{err}");
    let lines: Vec<&str> = err.lines().filter_map(|l| l.split_once("line ")).filter_map(|(_, l)| l.split(':').next()).collect();
    assert_eq!(lines, ["3", "6"], "{err}");
    assert_eq!(file_lines(&nagz(&out)), in_lib([12, 14, 19, 20, 25, 32]), "{err}");
}

/// An attribute that turns a lint on by the name that it had before asks for the types too: the syntax alone takes the `unwrap` of
/// another type for std's.
#[test]
fn a_lint_s_old_name_asks_for_types() {
    let dir = Dir::new("old-name");
    let on = LEVELS.split_once("\n\n").expect("two tables").1;
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{on}")).write(
        "src/lib.rs",
        "#[warn(clippy::option_unwrap_used)]\npub fn f(o: Option<u8>) -> u8 {\n    own().unwrap();\n    o.unwrap()\n}\n\n\
         pub struct Own;\n\nimpl Own {\n    pub fn unwrap(&self) {}\n}\n\npub fn own() -> Own {\n    Own\n}\n",
    );
    let out = dir.nagz(&["--types"]);
    assert_eq!(nagz(&out), clippy(&dir), "{}", stderr(&out));
    assert_eq!(nagz(&out).len(), 1, "{}", stderr(&out));
    assert_ne!(nagz(&dir.nagz(&[])), nagz(&out));
}

/// Each is a call that has no answer, so the run is no pass, and the rest is still checked.
#[test]
fn what_has_no_answer_is_said() {
    let lib = "pub fn known() {\n    Some(1).unwrap();\n}\n\n\
               pub fn no_type() {\n    missing::thing().unwrap();\n}\n\n\
               #[allow(clippy::unwrap_used)]\npub fn no_type_and_allowed() {\n    missing::thing().unwrap();\n}\n\n\
               pub fn no_macro() {\n    missing!(Some(1).unwrap());\n}\n\n\
               missing_items! { fn f() { Some(1).unwrap(); } }\n\n\
               #[cfg(not(test))]\npub fn no_test() {\n    Some(1).unwrap();\n}\n\n\
               #[cfg(target_os = \"solaris\")]\npub fn elsewhere() {\n    Some(1).unwrap();\n}\n\n\
               pub fn other_macro() {\n    missing!(1);\n}\n\n\
               #[cfg(not(test))]\nmod plain;\n";
    let dir = Dir::library("gaps", lib);
    dir.write("src/plain.rs", "pub fn f() {\n    Some(1).unwrap();\n}\n");
    let out = dir.nagz(&["--types"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(4), "{err}");
    // Those that only a build without `cfg(test)` has are answered.
    let found = in_lib([2, 22]).into_iter().chain(["src/plain.rs:2".to_owned()]).collect();
    assert_eq!(file_lines(&nagz(&out)), found, "{err}");
    let gaps: Vec<&str> = err.lines().filter_map(|l| l.split_once("line ")).map(|(_, l)| l).collect();
    let lines: Vec<&str> = gaps.iter().filter_map(|l| l.split(':').next()).collect();
    assert_eq!(lines, ["6", "15", "18"], "{err}");
    for (gap, why) in gaps.iter().zip(["no type", "can't expand", "`missing_items`"]) {
        assert!(gap.contains(why), "{gap}: {why}");
    }
}

/// The calls that the syntax tier misses too, in a type and in what only the build without `cfg(test)` has.
#[test]
fn what_the_syntax_misses_is_clippys() {
    let lib = "mod msg;\n\
               #[cfg(not(test))]\npub fn by_method() -> u8 {\n    msg::gives().expect(msg::MSG)\n}\n\
               #[cfg(not(test))]\npub fn by_path(v: Option<u8>) -> u8 {\n    msg::Opt::unwrap(v)\n}\n\
               pub struct A {\n    pub a: [u8; msg::length().expect(msg::MSG)],\n}\n\
               items! {\n    #[cfg(not(test))]\n    pub fn made() -> u8 {\n        msg::gives().expect(msg::MSG)\n    }\n}\n\
               #[cfg(not(test))]\nmod plain;\n\
               #[cfg(target_os = \"solaris\")]\nmod solaris;\n\
               #[allow(clippy::expect_used)]\npub struct B {\n    pub b: [u8; msg::length().expect(msg::MSG)],\n}\n\
               pub fn module(v: Option<u8>) -> u8 {\n    msg::unwrap(v)\n}\n\
               #[cfg(all(test, not(test)))]\npub fn never() -> u8 {\n    msg::gives().expect(msg::MSG)\n}\n";
    let msg = "#![allow(dead_code)]\npub const MSG: &str = \"no value\";\npub type Opt = Option<u8>;\n\
               pub const fn length() -> Option<usize> {\n    Some(1)\n}\npub fn gives() -> Opt {\n    None\n}\n\
               pub fn unwrap(v: Opt) -> u8 {\n    v.unwrap_or(1)\n}\n";
    let dir = Dir::library("missed", &format!("macro_rules! items {{\n    ($($t:tt)*) => {{ $($t)* }};\n}}\n{lib}"));
    let call = "pub fn f() -> u8 {\n    crate::msg::gives().expect(crate::msg::MSG)\n}\n";
    dir.write("clippy.toml", "allow-expect-in-consts = false\n").write("src/msg.rs", msg);
    dir.write("src/plain.rs", call).write("src/solaris.rs", call);
    is_clippys(&dir, 5);
    assert!(nagz(&dir.nagz(&[])).is_empty());
}

/// What an `include!` loads, and what it loads itself.
const UNWRAPPED_AND_INCLUDED: &str = r#"pub fn included(row: &unwrapped_far::Row, text: String, other: String) {
    let _ = row.margin("a").map(|x| x + 1).unwrap_or(0);
    let _ = row.margin("a").map(|x| x + 1).unwrap_or_else(|| 0);
    let _ = row.margin("a").map(|x| x + 1).unwrap_or_default();
    let _ = row.margin("a").map(|x| x + 1).unwrap_or(include!("one.rs"));
    let _ = row.margin("a").map(|_| "").unwrap_or(concat!("a", "b"));
    let _ = row.margin("a").map(|_| text.clone()).unwrap_or(text);
    let _ = row.margin("a").map(|_| String::new()).unwrap_or(other);
}
"#;

/// `map_unwrap_or`, whose receiver another file may give: what clippy says, by the rules that it has for a variable that is used twice, for
/// what a macro makes and for each `msrv`.
#[test]
fn a_map_that_is_unwrapped_is_clippys() {
    let dir = alone("unwrapped", "map_unwrap_or", "pub mod unwrapped;\npub mod unwrapped_far;\ninclude!(\"included.rs\");\n");
    dir.write("src/unwrapped.rs", include_str!("types/unwrapped.rs.txt"));
    dir.write("src/unwrapped_far.rs", include_str!("types/unwrapped_far.rs.txt"));
    // Code that an `include!` loads is written there, and no macro's.
    dir.write("src/included.rs", UNWRAPPED_AND_INCLUDED).write("src/one.rs", "1\n");
    is_clippys(&dir, 80);
    let found = lines_of(&nagz(&dir.nagz(&["--types"])), "src/included.rs");
    assert_eq!(found.len(), 5, "{found:?}");
    // Clippy's suggestion is there, as without types.
    let out = String::from_utf8(dir.nagz(&["--types"]).stdout).expect("utf-8");
    assert!(out.matches("help: use `map_or(<a>, <f>)` instead").count() > 15, "{out}");
}

/// `--fix` writes what clippy does for a receiver whose type another file gives, and leaves another type's `map` alone.
#[test]
fn a_map_that_is_unwrapped_is_fixed_as_clippy_does() {
    let make = |name: &str| {
        let dir = alone(
            name,
            "map_unwrap_or",
            "pub mod far;\npub fn f() -> u8 {\n    far::row().map(|x| x + 1).unwrap_or(0)\n}\npub fn g() -> u8 {\n    far::Own.map(|x| x + 1).unwrap_or(0)\n}\n",
        );
        let far = "pub fn row() -> Option<u8> {\n    None\n}\npub struct Own;\nimpl Own {\n    pub fn map(self, _: fn(u8) -> u8) -> Own {\n        self\n    }\n    pub fn unwrap_or(self, x: u8) -> u8 {\n        x\n    }\n}\n";
        dir.write("src/far.rs", far);
        dir
    };
    let read = |dir: &Dir| ["src/lib.rs", "src/far.rs"].map(|f| std::fs::read_to_string(dir.0.join(f)).expect("a file"));
    let (theirs, ours) = (make("fixed-by-clippy"), make("fixed"));
    let mut clippy = Command::new("cargo");
    clippy.args(["clippy", "--fix", "--allow-no-vcs", "--allow-dirty", "--all-targets", "--target-dir", "target/clippy"]);
    let out = clippy.current_dir(&theirs.0).output().expect("cargo runs");
    assert!(out.status.success(), "{}", stderr(&out));
    let fixes = ["--types", "--fix", "--allow-no-vcs"];
    // Without types the file doesn't say what `row` gives.
    let out = ours.nagz(&["--fix", "--allow-no-vcs"]);
    assert_eq!((out.status.code(), read(&ours)), (Some(0), read(&make("not-fixed"))), "{}", stderr(&out));
    for flags in [&[][..], &["--lib"]] {
        let ours = make("fixed-with-types");
        let out = ours.nagz(&[&fixes[..], flags].concat());
        assert_eq!((out.status.code(), nagz(&out).len()), (Some(0), 0), "{}", stderr(&out));
        assert!(stderr(&out).contains("fixed src/lib.rs (1 fix)"), "{}", stderr(&out));
        assert_eq!(read(&ours), read(&theirs));
        assert!(read(&ours)[0].contains("far::row().map_or(0, |x| x + 1)"), "{}", read(&ours)[0]);
    }
}

/// rust-analyzer has a text without a byte order mark and each `\r`, and the edits are to the file.
#[test]
fn a_file_with_a_mark_and_returns_is_fixed_where_the_call_is() {
    let code = "pub mod far;\npub fn f() -> u8 {\n    // The row, or nothing: see far.rs for what gives it and why.\n    far::row().map(|x| {\n        x + 1\n    }).unwrap_or(0)\n}\n";
    let fixed = code.replace(".map(|x|", ".map_or(0, |x|").replace("}).unwrap_or(0)", "})");
    for (name, mark, end) in [("plain", "", "\n"), ("mark", "\u{feff}", "\n"), ("returns", "", "\r\n"), ("both", "\u{feff}", "\r\n")] {
        let dir = alone(&format!("fixed-{name}"), "map_unwrap_or", "");
        // Lines above the call, so that a place without them is far from the right one.
        let text = |code: &str| {
            let head = format!("#![allow(clippy::all)]\n#![warn(clippy::map_unwrap_or)]\n{}", "// é\n".repeat(35));
            format!("{mark}{}", format!("{head}{code}").replace('\n', end))
        };
        dir.write("src/far.rs", "pub fn row() -> Option<u8> {\n    None\n}\n").write("src/lib.rs", &text(code));
        let json = String::from_utf8(dir.nagz(&["--types", "--message-format", "json"]).stdout).expect("utf-8");
        let line: serde_json::Value = serde_json::from_str(json.lines().next().expect("a finding")).expect("json");
        let spans = line["children"].as_array().expect("children").iter().flat_map(|c| c["spans"].as_array().expect("spans"));
        let at = |span: &serde_json::Value, key: &str| usize::try_from(span[key].as_u64().expect("a place")).expect("a size");
        let whole = text(code);
        let replaced: Vec<&str> = spans.map(|s| &whole[at(s, "byte_start")..at(s, "byte_end")]).collect();
        assert!(replaced.contains(&"map") && replaced.contains(&".unwrap_or(0)"), "{name}: {replaced:?}");
        let out = dir.nagz(&["--types", "--fix", "--allow-no-vcs"]);
        assert_eq!(out.status.code(), Some(0), "{name}: {}", stderr(&out));
        assert_eq!(std::fs::read_to_string(dir.0.join("src/lib.rs")).expect("a file"), text(&fixed), "{name}");
    }
}

/// One whose receiver has no type has no answer, and neither has one that a macro was given that can't be expanded. No `msrv` below 1.98 asks for
/// that of an `unwrap_or_default`, and what clippy leaves alone for its text needs none.
#[test]
fn a_map_that_is_unwrapped_without_an_answer_is_said() {
    let code = "pub fn f() {\n    missing::thing().map(|x| x).unwrap_or(0);\n    missing::thing().map(|x| x).unwrap_or_default();\n    \
                missing!(Some(1).map(|x| x).unwrap_or_else(|| 1));\n    missing::thing().unwrap_or(0);\n    \
                missing::thing().map(|x| x).unwrap_or(vec![]);\n    Some(1).map(|x| x).unwrap_or(missing::thing());\n}\n\n\
                #[clippy::msrv = \"1.97\"]\npub fn g() {\n    missing::thing().map(|x| x).unwrap_or_default();\n    \
                missing::thing().map(|x| x).unwrap_or(0);\n}\n\n\
                #[allow(clippy::map_unwrap_or)]\npub fn h() {\n    missing::thing().map(|x| x).unwrap_or(0);\n}\n";
    let dir = alone("unwrapped-gaps", "map_unwrap_or", code);
    let out = dir.nagz(&["--types"]);
    let err = stderr(&out);
    // The code starts on line 3.
    assert_eq!((out.status.code(), file_lines(&nagz(&out))), (Some(4), in_lib([9])), "{err}");
    let lines: Vec<&str> = err.lines().filter_map(|l| l.split_once("line ")?.1.split(':').next()).collect();
    assert_eq!(lines, ["4", "5", "6", "15"], "{err}");
}

/// Nothing is loaded when no lint on types is on, and a workspace that would not load is fine then.
#[test]
fn no_lint_on_types_loads_nothing() {
    let dir = Dir::new("off");
    let cargo = PACKAGE.replace("off = []", "off = [\"missing\"]");
    dir.write("Cargo.toml", &cargo).write("src/lib.rs", "pub fn f() {\n    Some(1).unwrap();\n}\n");
    let out = dir.nagz(&["--types", "--preview", "clippy::needless_return"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stderr(&out).contains("no lint on types is on"), "{}", stderr(&out));
    let on = ["--types", "--preview", "clippy::unwrap_used", "-W", "clippy::unwrap_used"];
    let out = dir.nagz(&on);
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    assert!(out.stdout.is_empty() && stderr(&out).contains("missing"), "{}", stderr(&out));
}

/// What a build script would have made isn't there, so there is no answer.
#[test]
fn a_build_script_that_fails_is_said() {
    let dir = Dir::library("script", "include!(concat!(env!(\"OUT_DIR\"), \"/made.rs\"));\n");
    dir.write("build.rs", "fn main() {\n    std::process::exit(1);\n}\n");
    let out = dir.nagz(&["--types"]);
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
}

/// The findings of `found` in what a build script wrote, by the file's name there: each tool has an `OUT_DIR` of its own.
fn written(found: &Findings) -> Findings {
    let mut out = Findings::new();
    for (place, times) in found {
        let Some((said, at)) = place.split_once(" at ") else { continue };
        if let Some((_, name)) = at.split_once("/out/") {
            *out.entry(format!("{said} at {name}")).or_default() += times;
        }
    }
    out
}

/// A crate whose build script writes most of it.
fn with_a_script(name: &str) -> Dir {
    let dir = Dir::new(name);
    let lib = "include!(concat!(env!(\"OUT_DIR\"), \"/items.rs\"));\n\n\
               macro_rules! load {\n    ($name:literal) => {\n        include! { concat!(env!(\"OUT_DIR\"), \"/\", $name, \".rs\") }\n    };\n}\n\n\
               #[allow(clippy::unwrap_used)]\npub mod quiet {\n    include!(concat!(env!(\"OUT_DIR\"), \"/quiet.rs\"));\n}\n\n\
               pub mod by_macro {\n    load!(\"by_macro\");\n}\n\n\
               pub mod nested {\n    #![allow(clippy::modulo_one)]\n    include!(concat!(env!(\"OUT_DIR\"), \"/nested.rs\"));\n}\n\n\
               pub mod mods {\n    include!(concat!(env!(\"OUT_DIR\"), \"/mods.rs\"));\n}\n\n\
               pub fn value() -> i32 {\n    include!(concat!(env!(\"OUT_DIR\"), \"/value.rs\"))\n}\n\n\
               #[allow(clippy::unwrap_used)]\npub fn value_quiet() -> i32 {\n    include!(concat!(env!(\"OUT_DIR\"), \"/value_quiet.rs\"))\n}\n\n\
               pub fn value_by_macro() -> i32 {\n    load!(\"value_by_macro\")\n}\n\n\
               #[cfg(test)]\npub mod in_tests {\n    include!(concat!(env!(\"OUT_DIR\"), \"/in_tests.rs\"));\n}\n";
    let lints = ["approx_constant", "disallowed_types", "modulo_one", "unwrap_used"];
    let levels: String = lints.iter().map(|lint| format!("{lint} = \"warn\"\n")).collect();
    let preview: Vec<String> = lints.iter().map(|lint| format!("\"clippy::{lint}\"")).collect();
    let tables = format!("[lints.clippy]\n{levels}\n[workspace.metadata.nagz]\npreview = [{}]\n", preview.join(", "));
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{tables}")).write("src/lib.rs", lib);
    dir.write("clippy.toml", "allow-unwrap-in-tests = true\ndisallowed-types = [\"std::collections::HashMap\"]\n");
    dir.write("build.rs", include_str!("types/written.rs.txt"));
    dir
}

/// What a build script writes to `OUT_DIR` is linted where a crate loads it, at the levels there.
#[test]
fn the_files_of_a_build_script_are_clippys() {
    let dir = with_a_script("written");
    let clippys = written(&clippy(&dir));
    for args in [&["--types"][..], &["--types", "--workspace", "--all-targets"]] {
        let out = dir.nagz(args);
        assert_eq!(written(&nagz(&out)), clippys, "{args:?}: {}", stderr(&out));
        assert_eq!(out.status.code(), Some(0), "{args:?}: {}", stderr(&out));
    }
    assert!(clippys.len() >= 14, "{clippys:#?}");
}

/// Also where cargo's `target` is outside of the directory: by its whole path then.
#[test]
fn a_build_script_may_write_outside_of_the_directory() {
    let (dir, target) = (with_a_script("written-far"), Dir::new("written-far-target"));
    let out =
        Command::new(env!("CARGO_BIN_EXE_nagz")).arg(&dir.0).arg("--types").env("CARGO_TARGET_DIR", &target.0).output().expect("nagz runs");
    let found = nagz(&out);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let far = format!(" at {}/", target.0.display());
    assert!(found.keys().filter(|place| place.contains("/out/")).all(|place| place.contains(&far)), "{found:#?}");
    assert_eq!(written(&found), written(&nagz(&dir.nagz(&["--types"]))));
    assert!(written(&found).len() >= 14, "{found:#?}");
}

/// `--fix` edits the source and not what a build script wrote, which has the same finding.
#[test]
fn what_a_build_script_writes_is_not_fixed() {
    let code = "pub fn f(o: Option<u8>) -> u8 {\n    o.map(|x| x + 1).unwrap_or(0)\n}\n";
    let dir = alone(
        "written-fix",
        "map_unwrap_or",
        &format!("{code}pub mod made {{\n    include!(concat!(env!(\"OUT_DIR\"), \"/made.rs\"));\n}}\n"),
    );
    dir.write("made.txt", code);
    dir.write(
        "build.rs",
        "fn main() {\n    let out = std::env::var(\"OUT_DIR\").unwrap_or_default();\n    \
         let _ = std::fs::copy(\"made.txt\", format!(\"{out}/made.rs\"));\n    println!(\"cargo:rerun-if-changed=build.rs\");\n}\n",
    );
    let out = dir.nagz(&["--types", "--fix", "--allow-dirty", "--allow-no-vcs"]);
    let found = nagz(&out);
    let [place] = found.keys().collect::<Vec<_>>()[..] else { panic!("{found:#?} {}", stderr(&out)) };
    let file = place.split_once(" at ").and_then(|(_, at)| at.split_once(':')).expect("a place").0;
    assert!(file.ends_with("/out/made.rs"), "{place}");
    let text = |path: &str| std::fs::read_to_string(dir.0.join(path)).expect("a file");
    assert_eq!(text(file), code);
    assert!(text("src/lib.rs").contains("map_or(0, "), "{}", text("src/lib.rs"));
}

/// What has no type there is said, by the path of the file, in one that is included and in one that a `mod` there loads.
#[test]
fn what_a_build_script_writes_without_an_answer_is_said() {
    let dir = Dir::library("written-gaps", "include!(concat!(env!(\"OUT_DIR\"), \"/made.rs\"));\n");
    let gap = "pub fn f() {\\n    missing::thing().unwrap();\\n}\\n";
    dir.write(
        "build.rs",
        &format!(
            "fn main() {{\n    let out = std::env::var(\"OUT_DIR\").unwrap_or_default();\n    \
             let _ = std::fs::write(format!(\"{{out}}/made.rs\"), \"pub mod more;\\n{gap}\");\n    \
             let _ = std::fs::write(format!(\"{{out}}/more.rs\"), \"{gap}\");\n}}\n"
        ),
    );
    let out = dir.nagz(&["--types"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(4), "{err}");
    for place in ["/out/made.rs wasn't checked: line 3:", "/out/more.rs wasn't checked: line 2:"] {
        assert!(err.contains(place), "{place}: {err}");
    }
}

/// rust-analyzer would take minutes for it, or the whole stack.
#[test]
fn a_file_that_nests_too_deep_loads_nothing() {
    let deep = format!("pub fn f() {{\n    Some({}1{}).unwrap();\n}}\n", "(".repeat(20_000), ")".repeat(20_000));
    let out = Dir::library("deep", &deep).nagz(&["--types"]);
    assert_eq!(out.status.code(), Some(4));
    assert!(stderr(&out).contains("src/lib.rs nests too deep"), "{}", stderr(&out));
}

/// What `skip` in nagz's table leaves out needs no answer: a package that is no member, and one that `exclude` names and the
/// package in `member` depends on, which rust-analyzer loads. `root` ends with nagz's table.
fn the_table_skips(name: &str, root: &str, member: &str) {
    let unwrap = "pub fn f(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n";
    let gap = "pub fn gap() {\n    missing!(Some(1).unwrap());\n}\n";
    let dir = Dir::new(name);
    dir.write("Cargo.toml", root).write(&format!("{member}src/lib.rs"), unwrap);
    if !member.is_empty() {
        let depends = "[dependencies]\nused.path = \"../fixtures/used\"\n";
        dir.write(&format!("{member}Cargo.toml"), &format!("{}\n{depends}", warned("a")));
    }
    dir.write("fixtures/x/Cargo.toml", &warned("x")).write("fixtures/x/src/lib.rs", unwrap);
    dir.write("fixtures/used/Cargo.toml", &warned("used")).write("fixtures/used/src/lib.rs", gap);
    let out = dir.nagz(&["--types"]);
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    for file in ["fixtures/x/src/lib.rs", "fixtures/used/src/lib.rs"] {
        assert!(stderr(&out).contains(&format!("{file} wasn't checked")), "{}", stderr(&out));
    }
    dir.write("Cargo.toml", &format!("{root}skip = [\"fixtures\"]\n"));
    let out = dir.nagz(&["--types"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let found = nagz(&out);
    let places: Vec<&str> = found.keys().filter_map(|f| f.split_once(" at ")).map(|(_, at)| at).collect();
    assert_eq!(places, [format!("{member}src/lib.rs:2:5 by clippy::unwrap_used")]);
}

/// The manifest of a package with `unwrap_used` at warn.
fn warned(name: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[lints.clippy]\nunwrap_used = \"warn\"\n")
}

#[test]
fn what_the_table_skips_needs_no_answer() {
    let root = format!("{PACKAGE}exclude = [\"fixtures/used\"]\n\n[dependencies]\nused.path = \"fixtures/used\"\n\n{LEVELS}");
    the_table_skips("skip", &root, "");
}

#[test]
fn what_the_table_of_a_virtual_root_skips_needs_no_answer() {
    let root = "[workspace]\nmembers = [\"a\"]\nexclude = [\"fixtures/used\"]\nresolver = \"3\"\n\n\
                [workspace.metadata.nagz]\npreview = [\"clippy::unwrap_used\"]\n";
    the_table_skips("skip-virtual", root, "a/");
}

/// rust-analyzer has no body of a package that is no member, such as a fixture: an error, unless the root's table skips it.
#[test]
fn a_package_that_the_table_skips_needs_no_types() {
    let text = "pub fn f() {\n    Some(1).unwrap();\n}\n";
    let dir = Dir::library("skipped", text);
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{LEVELS}skip = [\"fixtures\"]\n"));
    dir.write("fixtures/x/Cargo.toml", "[package]\nname = \"x\"\nversion = \"0.0.0\"\nedition = \"2024\"\n");
    dir.write("fixtures/x/src/lib.rs", text);
    // The fixture has no `[lints]` of its own.
    let out = dir.nagz(&["--types", "-W", "clippy::unwrap_used"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let found: Vec<String> = nagz(&out).into_keys().collect();
    assert!(found.len() == 1 && found[0].contains("src/lib.rs:2:"), "{found:?}");
}

/// What would be an answer about something else is refused.
#[test]
fn other_modes_and_directories_are_refused() {
    let dir = Dir::library("refused", "pub fn f() {\n    Some(1).unwrap();\n}\n");
    for args in [&["--types", "--doc-links"][..], &["--types", "--base", "HEAD"], &["--types", "--skip", "src"]] {
        assert_eq!(dir.nagz(args).status.code(), Some(2), "{args:?}");
    }
    let inner = Command::new(env!("CARGO_BIN_EXE_nagz"))
        .arg(dir.0.join("src"))
        .args(["--types", "--preview", "clippy::unwrap_used", "-W", "clippy::unwrap_used"])
        .output()
        .expect("nagz runs");
    assert_eq!(inner.status.code(), Some(2), "{}", stderr(&inner));
    assert!(stderr(&inner).contains("no Cargo.toml"), "{}", stderr(&inner));
}

/// A run over its limit on memory has no findings, rather than some, and one under it has all.
#[test]
fn a_run_over_its_memory_is_said() {
    let dir = Dir::library("memory", "pub fn f() {\n    Some(1).unwrap();\n}\n");
    // rust-analyzer has more than this once std is read.
    let over = dir.nagz(&["--types", "--max-memory", "16"]);
    assert_eq!(over.status.code(), Some(4), "{}", stderr(&over));
    assert!(stderr(&over).contains("over the 16 MiB of --max-memory, so nothing was checked"), "{}", stderr(&over));
    assert!(over.stdout.is_empty(), "{}", String::from_utf8_lossy(&over.stdout));
    let configured = dir.nagz(&["--types", "--workspace", "--max-memory", "16"]);
    assert_eq!(configured.status.code(), Some(4), "{}", stderr(&configured));
    assert!(configured.stdout.is_empty(), "{}", String::from_utf8_lossy(&configured.stdout));
    let under = dir.nagz(&["--types", "--max-memory", "100000"]);
    assert_eq!((under.status.code(), nagz(&under).len()), (Some(0), 1), "{}", stderr(&under));
}

#[test]
fn a_limit_on_memory_that_would_not_hold_is_refused() {
    let dir = Dir::library("memory-refused", "pub fn f() {}\n");
    for args in
        [&["--max-memory", "4096"][..], &["--types", "--max-memory", "0"], &["--types", "--max-memory", "4G"], &["--types", "--max-memory"]]
    {
        assert_eq!(dir.nagz(args).status.code(), Some(2), "{args:?}");
    }
}

/// What clippy.toml's `disallowed-methods` names, by what a receiver's type and a path say.
const DISALLOWED: &str = "[workspace.metadata.nagz]\npreview = [\"clippy::disallowed_methods\"]\n";

/// Each form that a configured path has and each way to call its item: aliases, a `pub use`, traits, constructors, primitive types.
#[test]
fn what_disallowed_paths_name_is_clippys() {
    let dir = Dir::new("disallowed-names");
    let head = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n");
    dir.write("dep/Cargo.toml", &head("dep")).write("dep/src/lib.rs", include_str!("types/disallowed/dep.rs.txt"));
    dir.write("Cargo.toml", &format!("{}[workspace]\n\n{DISALLOWED}\n[dependencies]\ndep.path = \"dep\"\n", head("names")));
    dir.write("src/lib.rs", include_str!("types/disallowed/names.rs.txt"))
        .write("clippy.toml", include_str!("types/disallowed/names.toml"));
    is_clippys(&dir, 45);
}

/// #138: a type alias of another crate is one that only types follow, so with them nothing is left unchecked.
#[test]
fn types_answer_what_a_crate_may_hand_on() {
    let dir = Dir::new("disallowed-alias");
    let head = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n");
    dir.write("dep/Cargo.toml", &head("dep")).write("dep/src/lib.rs", "pub type Instant = std::time::Instant;\n");
    dir.write("Cargo.toml", &format!("{}[workspace]\n\n{DISALLOWED}\n[dependencies]\ndep.path = \"dep\"\n", head("alias")));
    dir.write("src/lib.rs", "pub fn f() {\n    let _ = dep::Instant::now();\n}\n");
    dir.write("clippy.toml", "disallowed-methods = [\"std::time::Instant::now\"]\n");
    for (args, code, found) in [(&["-D", "warnings"][..], 4, false), (&["-D", "warnings", "--types"], 1, true)] {
        let out = dir.nagz(args);
        let [found_there, err] = [&out.stdout, &out.stderr].map(|text| String::from_utf8_lossy(text).into_owned());
        assert_eq!(out.status.code(), Some(code), "{args:?}: {err}");
        assert_eq!(
            (found_there.contains("src/lib.rs:2:13"), err.contains("`dep::Instant::now` is the disallowed")),
            (found, !found),
            "{err}"
        );
    }
}

/// A workspace whose members have lists of their own: calls in macros of each kind, in items of blocks, and in each build; std that a
/// `no_std` crate lacks.
#[test]
fn disallowed_calls_are_clippys() {
    let dir = Dir::new("disallowed-calls");
    let member = |name: &str, rest: &str| {
        let head = format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n");
        dir.write(&format!("{name}/Cargo.toml"), &format!("{head}{rest}"));
    };
    dir.write("Cargo.toml", &format!("[workspace]\nmembers = [\"a\", \"b\", \"m\", \"n\"]\nresolver = \"3\"\n\n{DISALLOWED}"));
    member("a", "[features]\noff = []\n\n[dependencies]\nb.path = \"../b\"\nm.path = \"../m\"\n");
    member("b", "");
    member("m", "[lib]\nproc-macro = true\n");
    member("n", "");
    dir.write("clippy.toml", include_str!("types/disallowed/calls.toml"));
    dir.write("b/clippy.toml", "disallowed-methods = [\"std::time::Instant::now\", \"std::thread::sleep\"]\n");
    dir.write("a/src/lib.rs", include_str!("types/disallowed/calls.rs.txt"));
    dir.write("a/src/names.rs", "use b::other as third;\n\npub fn f() {\n    third();\n    crate::here();\n}\n");
    dir.write("a/examples/ex.rs", "fn main() {\n    a::here();\n    b::other();\n}\n");
    dir.write(
        "a/tests/it.rs",
        "#[test]\nfn it() {\n    a::here();\n    assert_eq!(std::time::Instant::now().elapsed().as_secs(), 0);\n}\n",
    );
    dir.write("b/src/lib.rs", include_str!("types/disallowed/b.rs.txt"))
        .write("m/src/lib.rs", include_str!("types/disallowed/macros.rs.txt"));
    let no_std =
        "#![no_std]\n\npub fn f(d: core::time::Duration) -> u64 {\n    d.as_millis();\n    Some(1).unwrap();\n    d.as_secs()\n}\n";
    dir.write("n/src/lib.rs", no_std).write("n/tests/it.rs", "#[test]\nfn it() {\n    core::time::Duration::ZERO.as_millis();\n}\n");
    is_clippys(&dir, 45);
}

/// Only tests have the dev-dependencies, so one that has std gives a `no_std` library no `std::` path to look up in its build without
/// tests, nor one that another crate's tests have. A package that is its own dev-dependency keeps its library in each build of its binary.
#[test]
fn a_dev_dependency_counts_only_where_tests_are_built() {
    let dir = Dir::new("disallowed-dev-dependency");
    let member = |name: &str, rest: &str| {
        let head = format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[lints]\nworkspace = true\n\n");
        dir.write(&format!("{name}/Cargo.toml"), &format!("{head}{rest}"));
    };
    let on = "[workspace.lints.clippy]\ndisallowed_methods = \"warn\"\ndisallowed_types = \"warn\"\n\n\
              [workspace.metadata.nagz]\npreview = [\"clippy::disallowed_methods\", \"clippy::disallowed_types\"]\n";
    dir.write("Cargo.toml", &format!("[workspace]\nmembers = [\"a\", \"b\", \"c\", \"d\", \"has-std\"]\nresolver = \"3\"\n\n{on}"));
    dir.write(
        "clippy.toml",
        "disallowed-methods = [\"std::mem::drop\", \"d::f\"]\ndisallowed-types = [\"std::string::String\", \"d::T\"]\n",
    );
    member("a", "[dev-dependencies]\nhas-std.path = \"../has-std\"\n");
    member("b", "[dependencies]\na.path = \"../a\"\n");
    // One that is a dependency too counts in each build.
    member("c", "[dependencies]\nhas-std.path = \"../has-std\"\n\n[dev-dependencies]\nhas-std.path = \"../has-std\"\n");
    member("d", "[features]\nx = []\n\n[dev-dependencies]\nd = { path = \".\", features = [\"x\"] }\n");
    dir.write("d/src/lib.rs", "#![no_std]\n\npub struct T;\n\npub fn f() {}\n");
    dir.write(
        "d/src/main.rs",
        "fn main() {\n    d::f();\n    #[cfg(not(test))]\n    g(d::T);\n}\n\n#[cfg(not(test))]\nfn g(_: d::T) {\n    d::f();\n}\n",
    );
    member("has-std", "");
    dir.write("has-std/src/lib.rs", "pub fn f() {}\n");
    let lib = "#![no_std]\nextern crate alloc;\n\npub fn f(s: alloc::string::String) {\n    drop(s);\n}\n\n\
               #[cfg(not(test))]\npub fn g(s: alloc::string::String) {\n    drop(s);\n}\n";
    for name in ["a", "b", "c"] {
        // rustc loads only the crates that the source names.
        let uses = match name {
            "b" => "pub use a::f as of_a;\n",
            "c" => "pub use has_std::f as with_std;\n",
            _ => "",
        };
        dir.write(&format!("{name}/src/lib.rs"), &format!("{lib}{uses}"));
    }
    dir.write("a/tests/it.rs", "#[test]\nfn it() {\n    has_std::f();\n    drop(String::new());\n}\n");
    is_clippys(&dir, 13);
    let builds = [(&["-p", "a", "--lib"][..], 0), (&["-p", "b", "--lib"], 0), (&["-p", "c", "--lib"], 4), (&["-p", "d", "--bins"], 3)];
    for (flags, count) in builds {
        let out = dir.nagz(&[&["--types"], flags].concat());
        assert_eq!((nagz(&out), out.status.code()), (clippy_with(&dir, flags), Some(0)), "{flags:?}: {}", stderr(&out));
        assert_eq!(nagz(&out).len(), count, "{flags:?}");
    }
}

/// What a proc macro writes is in no text of the workspace: each way to call one, where nothing else has the name of a listed method.
#[test]
fn disallowed_calls_that_proc_macros_alone_write_are_clippys() {
    let dir = Dir::new("disallowed-proc-macros");
    let head = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n");
    dir.write("m/Cargo.toml", &format!("{}[lib]\nproc-macro = true\n", head("m")));
    dir.write("m/src/lib.rs", include_str!("types/disallowed/alone_macros.rs.txt"));
    dir.write("dep/Cargo.toml", &format!("{}[dependencies]\nm.path = \"../m\"\n", head("dep")));
    dir.write(
        "dep/src/lib.rs",
        "pub use m;\npub use m::nap as rest;\n#[macro_export]\nmacro_rules! through {\n    () => {\n        $crate::m::nap!()\n    };\n}\n",
    );
    dir.write("Cargo.toml", &format!("{}[workspace]\n\n{DISALLOWED}\n[dependencies]\ndep.path = \"dep\"\nm.path = \"m\"\n", head("a")));
    dir.write("src/lib.rs", include_str!("types/disallowed/alone.rs.txt"));
    dir.write("clippy.toml", "disallowed-methods = [\"std::thread::sleep\"]\n");
    is_clippys(&dir, 20);
    // Where no `macro_rules!` of a file names one, so that nothing else lets the body through.
    dir.write("src/lib.rs", "m::define!();\npub fn by_a_defined_one() {\n    defined!();\n}\n").write("dep/src/lib.rs", "");
    is_clippys(&dir, 1);
    dir.write("src/lib.rs", "pub fn alone() {\n    m::nap!();\n}\n");
    is_clippys(&dir, 1);
}

/// Each place that a type, a bound, a path or a `use` has, by each kind of name for it, in macros of each kind too.
#[test]
fn disallowed_types_are_clippys() {
    let dir = Dir::new("disallowed-types");
    let head = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n");
    let on = "[workspace]\n\n[workspace.metadata.nagz]\npreview = [\"clippy::disallowed_types\"]\n\n[lints.clippy]\ndisallowed_types = \"warn\"\n\n";
    dir.write("Cargo.toml", &format!("{}{on}[dependencies]\ndep.path = \"dep\"\nm.path = \"m\"\n", head("names")));
    dir.write("dep/Cargo.toml", &head("dep")).write("dep/src/lib.rs", include_str!("types/disallowed/types_dep.rs.txt"));
    dir.write("m/Cargo.toml", &format!("{}[lib]\nproc-macro = true\n", head("m")));
    dir.write("m/src/lib.rs", include_str!("types/disallowed/types_macros.rs.txt"));
    dir.write("src/lib.rs", include_str!("types/disallowed/types.rs.txt"))
        .write("clippy.toml", include_str!("types/disallowed/types.toml"));
    is_clippys(&dir, 165);
}

/// A listed name that rust-analyzer can't tell is no clean answer, whether it is a type, a `use` or what is before a function's name.
#[test]
fn a_disallowed_type_without_an_answer_is_said() {
    let lib = "use missing::Gone;\n\npub fn a_type(_: missing::HashMap<u8, u8>) {}\n\npub fn a_path() {\n    missing::HashMap::new();\n}\n\n\
               use missing::HashMap;\n\n#[allow(clippy::disallowed_types)]\npub fn allowed(_: missing::HashMap<u8, u8>) {}\n\n\
               #[cfg(any())]\npub fn left_out(_: missing::HashMap<u8, u8>) {}\n\npub fn other(_: Gone) {}\n\npub fn a_macro(_: missing!(HashMap<u8, u8>)) {}\n";
    let dir = Dir::new("disallowed-type-unknown");
    let on = "[workspace.metadata.nagz]\npreview = [\"clippy::disallowed_types\"]\n";
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{on}")).write("src/lib.rs", lib);
    dir.write("clippy.toml", "disallowed-types = [\"std::collections::HashMap\"]\n");
    let out = dir.nagz(&["--types"]);
    let err = stderr(&out);
    assert_eq!((out.status.code(), nagz(&out)), (Some(4), Findings::new()), "{err}");
    let lines: Vec<&str> = err.lines().filter_map(|l| l.split_once("line ")?.1.split(':').next()).collect();
    assert_eq!(lines, ["3", "6", "9", "19"], "{err}");
    // With no list there is nothing to load for.
    dir.write("clippy.toml", "");
    let out = dir.nagz(&["--types"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stderr(&out).contains("no lint on types is on"), "{}", stderr(&out));
}

/// A file that no loaded crate has is no clean answer either when a `use .. as` gives a listed type another name there, in a `{ .. }` too. A file
/// that is loaded has an answer for a name that is of something else.
#[test]
fn a_renamed_type_in_a_package_that_is_no_member_is_said() {
    let dir = Dir::new("disallowed-type-renamed");
    let head = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n");
    let on = "[workspace]\n\n[workspace.metadata.nagz]\npreview = [\"clippy::disallowed_types\"]\n";
    let other = "mod mine {\n    pub struct HashMap;\n}\nuse mine::{HashMap as Map};\npub fn f(_: Map) {}\n\
                 pub mod more {\n    pub struct Map;\n    pub fn g(_: Map) {\n        use super::mine::{HashMap as Inner};\n        let _: Inner;\n    }\n}\n";
    dir.write("Cargo.toml", &format!("{}{on}", head("one"))).write("src/lib.rs", other);
    dir.write("clippy.toml", "disallowed-types = [\"std::collections::HashMap\"]\n");
    let clean = dir.nagz(&["--types"]);
    assert_eq!((clean.status.code(), nagz(&clean)), (Some(0), Findings::new()), "{}", stderr(&clean));
    dir.write("tool/Cargo.toml", &head("tool"));
    let lib = "use std::collections::{HashMap as Map};\nuse Map as Again;\npub fn f(_: Map<u8, u8>) {}\npub fn g(_: Again<u8, u8>) {}\n";
    dir.write("tool/src/lib.rs", lib);
    let out = dir.nagz(&["--types"]);
    let err = stderr(&out);
    assert_eq!((out.status.code(), nagz(&out)), (Some(4), Findings::new()), "{err}");
    let lines: Vec<&str> = err.lines().filter_map(|l| l.split_once("line ")?.1.split(':').next()).collect();
    assert_eq!(lines, ["2", "3", "4"], "{err}");
}

/// Each kind of macro and of place for its call, by each kind of name for it, and whose levels it has.
#[test]
fn disallowed_macros_are_clippys() {
    let dir = Dir::new("disallowed-macros");
    let head = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n");
    let on = "[workspace]\n\n[workspace.metadata.nagz]\npreview = [\"clippy::disallowed_macros\"]\n\n[lints.clippy]\ndisallowed_macros = \"warn\"\n\n";
    dir.write("Cargo.toml", &format!("{}{on}[dependencies]\ndep.path = \"dep\"\nm.path = \"m\"\n", head("names")));
    dir.write("dep/Cargo.toml", &head("dep")).write("dep/src/lib.rs", include_str!("types/disallowed/listed_macros_dep.rs.txt"));
    dir.write("m/Cargo.toml", &format!("{}[lib]\nproc-macro = true\n", head("m")));
    dir.write("m/src/lib.rs", include_str!("types/disallowed/listed_macros_procs.rs.txt"));
    dir.write("src/lib.rs", include_str!("types/disallowed/listed_macros.rs.txt"))
        .write("src/more.rs", include_str!("types/disallowed/listed_macros_more.rs.txt"))
        .write("clippy.toml", include_str!("types/disallowed/listed_macros.toml"));
    is_clippys(&dir, 175);
    // The crate's own levels in a build of its tests alone, for what only that has and for what both have.
    let lib = "#![cfg_attr(test, allow(clippy::disallowed_macros))]\npub fn f(x: u8) -> bool {\n    println!();\n    matches!(x, 1)\n}\n\n\
               #[cfg(test)]\nmod tests;\n";
    dir.write("src/lib.rs", lib).write("src/tests.rs", "#[test]\nfn t() {\n    println!();\n    assert!(matches!(1, 1));\n}\n");
    is_clippys(&dir, 2);
}

/// A call by a listed name that rust-analyzer has no macro for, or that no loaded crate has, is no clean answer.
#[test]
fn a_disallowed_macro_without_an_answer_is_said() {
    let lib = "use missing::shout as say;\n\npub fn a_path() {\n    missing::shout!();\n}\n\npub fn renamed() {\n    say!();\n}\n\n\
               missing::shout!();\n\n#[cfg(any())]\npub fn left_out() {\n    missing::shout!();\n}\n\npub fn other() {\n    shout();\n    println!();\n}\n\nfn shout() {}\n";
    let dir = Dir::new("disallowed-macro-unknown");
    let on = "[workspace.metadata.nagz]\npreview = [\"clippy::disallowed_macros\"]\n";
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{on}")).write("src/lib.rs", lib);
    dir.write("clippy.toml", "disallowed-macros = [\"std::shout\"]\n");
    let out = dir.nagz(&["--types"]);
    let err = stderr(&out);
    assert_eq!((out.status.code(), nagz(&out)), (Some(4), Findings::new()), "{err}");
    let lines: BTreeSet<&str> = err.lines().filter_map(|l| l.split_once("line ")?.1.split(':').next()).collect();
    assert_eq!(lines, BTreeSet::from(["11", "4", "8"]), "{err}");
    // A file that no crate of the workspace has.
    dir.write("src/lib.rs", "").write("tool/Cargo.toml", &PACKAGE.replace("one", "tool").replace("[workspace]\n", ""));
    dir.write("tool/src/lib.rs", "pub fn f() {\n    std::shout!();\n}\n");
    let out = dir.nagz(&["--types"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(4), "{err}");
    assert!(err.contains("line 2") && err.contains("clippy::disallowed_macros"), "{err}");
}

/// The repro of #110: the syntax has the call on a variable, and only the types the one on a field. The reason goes with both.
#[test]
fn a_disallowed_method_of_a_field_needs_types() {
    let lib = "use std::time::{Duration, Instant};\n\npub struct Timer {\n    start: Instant,\n}\n\nimpl Timer {\n    pub fn spent(&self) -> Duration {\n        \
               self.start.elapsed()\n    }\n}\n\npub fn spent_local() -> Duration {\n    let t = Instant::now();\n    t.elapsed()\n}\n";
    let dir = Dir::new("disallowed-field");
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{DISALLOWED}")).write("src/lib.rs", lib);
    dir.write("clippy.toml", "disallowed-methods = [{ path = \"std::time::Instant::elapsed\", reason = \"use the clock\" }]\n");
    let texts = |out: &Output| String::from_utf8_lossy(&out.stdout).matches("= note: use the clock").count();
    let (without, with) = (dir.nagz(&[]), dir.nagz(&["--types"]));
    assert_eq!((without.status.code(), texts(&without)), (Some(0), 1), "{}", stderr(&without));
    assert_eq!((with.status.code(), texts(&with)), (Some(0), 2), "{}", stderr(&with));
    assert_eq!(dir.nagz(&["--types", "-D", "warnings"]).status.code(), Some(1));
}

/// A call by a listed name that rust-analyzer can't tell is no clean answer, and one of something else is.
#[test]
fn a_disallowed_name_without_an_answer_is_said() {
    let lib = "pub fn no_type() {\n    missing::thing().elapsed();\n}\n\npub fn no_macro() {\n    missing!(t.elapsed());\n}\n\npub fn no_type_of_path() {\n    \
               missing::Clock::elapsed();\n}\n\n#[allow(clippy::disallowed_methods)]\npub fn allowed() {\n    missing::thing().elapsed();\n}\n\n\
               pub fn other(elapsed: u8) -> u8 {\n    elapsed\n}\n";
    let dir = Dir::new("disallowed-unknown");
    dir.write("Cargo.toml", &format!("{PACKAGE}\n{DISALLOWED}")).write("src/lib.rs", lib);
    dir.write("clippy.toml", "disallowed-methods = [\"std::time::Instant::elapsed\"]\n");
    let out = dir.nagz(&["--types"]);
    let err = stderr(&out);
    assert_eq!((out.status.code(), nagz(&out)), (Some(4), Findings::new()), "{err}");
    let lines: Vec<&str> = err.lines().filter_map(|l| l.split_once("line ")?.1.split(':').next()).collect();
    assert_eq!(lines, ["2", "6", "10"], "{err}");
    // With no list there is nothing to load for.
    dir.write("clippy.toml", "");
    let out = dir.nagz(&["--types"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stderr(&out).contains("no lint on types is on"), "{}", stderr(&out));
}

const TWO: &str = "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n\n[workspace.lints.clippy]\nunwrap_used = \"warn\"\n\n\
                   [workspace.metadata.nagz]\npreview = [\"clippy::unwrap_used\", \"clippy::manual_map\"]\n";

/// A library whose `get` gives an `Option` only with the feature `y`, and one that calls it and has code for some builds alone.
fn two(name: &str) -> Dir {
    let member = |name: &str, more: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2021\"\n{more}\n[lints]\nworkspace = true\n")
    };
    let map = "(o: Option<u8>) -> Option<u8> {\n    match o {\n        Some(x) => Some(x + 1),\n        None => None,\n    }\n}\n";
    let dir = Dir::new(name);
    // Its own, or the one of this repository would count, unless another test has one above.
    dir.write("Cargo.toml", TWO).write("clippy.toml", "");
    dir.write("a/Cargo.toml", &member("a", "[features]\nx = [\"b/y\"]\n[dependencies]\nb = { path = \"../b\" }\n"));
    dir.write("b/Cargo.toml", &member("b", "[features]\ny = []\n"));
    dir.write(
        "b/src/lib.rs",
        "pub struct Own;\nimpl Own {\n    pub fn unwrap(self) {}\n}\n\
         #[cfg(feature = \"y\")]\npub fn get() -> Option<()> {\n    None\n}\n\
         #[cfg(not(feature = \"y\"))]\npub fn get() -> Own {\n    Own\n}\n",
    );
    let lib = format!(
        "pub fn f() {{\n    b::get().unwrap()\n}}\n\
         #[cfg(feature = \"x\")]\npub fn with_x{map}\
         #[cfg(target_arch = \"wasm32\")]\npub fn on_wasm{map}\
         #[cfg(not(debug_assertions))]\npub fn released{map}\
         #[cfg(test)]\nfn tested{map}\
         #[cfg(not(test))]\npub fn untested{map}"
    );
    dir.write("a/src/lib.rs", &lib);
    dir.write("a/tests/t.rs", "#[test]\nfn t() {\n    b::get().unwrap();\n}\n");
    dir
}

/// The types are those of the build that the flags name, and only what it compiles is asked for its types.
#[test]
fn with_cargo_s_flags_the_types_are_those_of_that_build() {
    let dir = two("flags");
    for (flags, count) in [
        (&["-p", "a"][..], 1),
        (&["-p", "a", "--features", "x"], 3),
        (&["--workspace", "--features", "b/y"], 2),
        (&["-p", "a", "--tests", "--all-features"], 5),
        (&["-p", "a", "--lib", "--release"], 2),
        (&["-p", "b", "--all-targets", "--all-features"], 0),
    ] {
        let out = dir.nagz(&[&["--types"], flags].concat());
        assert_eq!((nagz(&out), out.status.code()), (clippy_with(&dir, flags), Some(0)), "{flags:?}: {}", stderr(&out));
        assert_eq!(nagz(&out).len(), count, "{flags:?}");
    }
}

/// A listed type is what its name is of in the build that the flags name, and what hangs on what nagz can't tell of one is said.
#[test]
fn with_cargo_s_flags_a_listed_type_is_that_of_the_build() {
    let dir = two("flags-listed");
    let manifest = TWO.replace("unwrap_used", "disallowed_types");
    dir.write("Cargo.toml", &manifest).write("clippy.toml", "disallowed-types = [\"std::time::Instant\"]\n");
    let gives = |own: &str, std: &str| {
        format!("pub struct Own;\n#[cfg({own})]\npub use self::Own as Time;\n#[cfg({std})]\npub use std::time::Instant as Time;\n")
    };
    dir.write("b/src/lib.rs", &gives("not(feature = \"y\")", "feature = \"y\""));
    dir.write("a/src/lib.rs", "use b::Time as Mine;\npub fn f(_: Mine) {}\n#[cfg(feature = \"x\")]\npub fn g(_: std::time::Instant) {}\n");
    dir.write("a/tests/t.rs", "#[test]\nfn t() {\n    let _: Option<b::Time> = None;\n}\n");
    for (flags, count) in [
        (&["-p", "a"][..], 0),
        (&["-p", "a", "--features", "x"], 4),
        (&["-p", "a", "--tests", "--all-features"], 5),
        (&["--workspace", "--features", "b/y"], 3),
    ] {
        let out = dir.nagz(&[&["--types"], flags].concat());
        assert_eq!((nagz(&out), out.status.code()), (clippy_with(&dir, flags), Some(0)), "{flags:?}: {}", stderr(&out));
        assert_eq!(nagz(&out).len(), count, "{flags:?}");
    }
    dir.write("Cargo.toml", &format!("{manifest}[profile.release.package.b]\ndebug-assertions = true\n"));
    dir.write("b/src/lib.rs", &gives("not(debug_assertions)", "debug_assertions"));
    let out = dir.nagz(&["--types", "-p", "a", "--release"]);
    assert_eq!((nagz(&out), out.status.code()), (Findings::new(), Some(4)), "{}", stderr(&out));
    assert!(stderr(&out).contains("whether `clippy::disallowed_types` is there depends, for line 1, 2,"), "{}", stderr(&out));
}

/// Of a target whose `std` isn't there clippy says nothing, and the types need only its source.
#[test]
fn another_target_has_types_too_and_a_set_names_who_has_a_finding() {
    let dir = two("target");
    let out = dir.nagz(&["--types", "-p", "a", "--target", "wasm32-unknown-unknown"]);
    assert_eq!((nagz(&out).len(), out.status.code()), (2, Some(0)), "{}", stderr(&out));
    dir.write("set.toml", "wasm = \"-p a --target wasm32-unknown-unknown\"\nx = \"-p a --features x\"\n");
    let set = dir.0.join("set.toml");
    let out = dir.nagz(&["--types", "--config-set", set.to_str().expect("utf-8")]);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let of = |names: &str| text.matches(&format!(", in {names}\n")).count();
    assert_eq!((of("wasm"), of("x"), of("wasm, x")), (1, 2, 1), "{text}{}", stderr(&out));
}

/// What nagz can't tell of a build is an error, with types too, and none where no finding hangs on it.
#[test]
fn a_profile_that_is_not_known_is_said_with_types_too() {
    let dir = two("unknown");
    let config = "[profile.dev]\ndebug-assertions = false\n";
    dir.write(".cargo/config.toml", config);
    let out = dir.nagz(&["--types", "-p", "a"]);
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    assert!(stderr(&out).contains("whether `clippy::manual_map` is there depends, for line"), "{}", stderr(&out));
    let out = dir.nagz(&["--types", "-p", "b"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    // Also where the crate has a test's build beside the one that the profile counts for.
    dir.write(".cargo/config.toml", "").write("Cargo.toml", &format!("{TWO}[profile.dev]\npanic = \"abort\"\n"));
    dir.write("b/src/lib.rs", "#[cfg(panic = \"abort\")]\npub fn f(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n");
    let out = dir.nagz(&["--types", "-p", "b", "--all-targets"]);
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    assert!(stderr(&out).contains("whether `clippy::unwrap_used` is there depends, for line 3"), "{}", stderr(&out));
    // What cargo refuses is a bad argument, as without types.
    assert_eq!(dir.nagz(&["--types", "-p", "c"]).status.code(), Some(2));
}

/// A `cfg` that isn't known may decide a type in another crate, with none above the call: that is said, whichever way has the finding.
#[test]
fn a_type_that_hangs_on_a_profile_that_is_not_known_is_said() {
    let dir = two("hangs");
    // nagz takes a package's own setting for one that isn't known.
    dir.write("Cargo.toml", &format!("{TWO}[profile.release.package.b]\ndebug-assertions = true\n"));
    dir.write("a/src/lib.rs", "pub fn f() {\n    b::get().unwrap()\n}\npub fn sure(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n");
    let own = "pub struct Own;\nimpl Own {\n    pub fn unwrap(self) {}\n}\n";
    for (option, own_is, theirs) in [("debug_assertions", "not(debug_assertions)", 2), ("not(debug_assertions)", "debug_assertions", 1)] {
        let gets = format!(
            "{own}#[cfg({option})]\npub fn get() -> Option<()> {{\n    None\n}}\n#[cfg({own_is})]\npub fn get() -> Own {{\n    Own\n}}\n"
        );
        dir.write("b/src/lib.rs", &gets);
        let flags = ["-p", "a", "--release"];
        assert_eq!(clippy_with(&dir, &flags).values().sum::<usize>(), theirs, "{option}");
        let out = dir.nagz(&[&["--types"], &flags[..]].concat());
        assert_eq!(out.status.code(), Some(4), "{option}: {}", stderr(&out));
        assert!(stderr(&out).contains("whether `clippy::unwrap_used` is there depends, for line 2,"), "{option}: {}", stderr(&out));
        let found = nagz(&out);
        assert!(found.len() == 1 && found.keys().all(|f| f.contains("a/src/lib.rs:5:")), "{option}: {found:?}");
    }
}

/// Cargo gives a test no `panic` of a profile, so only the build without `cfg(test)` hangs on it.
#[test]
fn a_test_s_build_has_no_panic_of_a_profile() {
    let dir = two("panic");
    dir.write("Cargo.toml", &format!("{TWO}[profile.dev]\npanic = \"abort\"\n"));
    let flags = ["-p", "b", "--all-targets"];
    let run = |lib: &str| {
        dir.write("b/src/lib.rs", lib);
        dir.nagz(&[&["--types"], &flags[..]].concat())
    };
    let out = run("#[cfg(panic = \"unwind\")]\npub fn f(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n");
    assert_eq!((nagz(&out), out.status.code()), (clippy_with(&dir, &flags), Some(0)), "{}", stderr(&out));
    assert_eq!(nagz(&out).len(), 1);
    let out = run("pub struct Own;\nimpl Own {\n    pub fn unwrap(self) {}\n}\n\
         #[cfg(panic = \"abort\")]\npub fn get() -> Option<()> {\n    None\n}\n\
         #[cfg(panic = \"unwind\")]\npub fn get() -> Own {\n    Own\n}\n\
         #[cfg(not(test))]\npub fn f() {\n    get().unwrap()\n}\n");
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    assert!(stderr(&out).contains("whether `clippy::unwrap_used` is there depends, for line 15,"), "{}", stderr(&out));
}

/// Cargo builds a dependency by a path that is no member without `cfg(test)`, also for the tests of a member.
#[test]
fn a_path_dependency_that_is_no_member_has_no_test_build() {
    let dir = two("excluded");
    dir.write("Cargo.toml", &TWO.replace("[workspace]\n", "[workspace]\nexclude = [\"shared\"]\n"));
    dir.write("shared/Cargo.toml", "[package]\nname = \"shared\"\nversion = \"0.0.0\"\nedition = \"2021\"\n");
    dir.write(
        "a/Cargo.toml",
        "[package]\nname = \"a\"\nversion = \"0.0.0\"\nedition = \"2021\"\n[dependencies]\nshared = { path = \"../shared\" }\n\
         [lints]\nworkspace = true\n",
    );
    dir.write("a/src/lib.rs", "pub fn f() -> u8 {\n    shared::get().unwrap()\n}\n");
    dir.write("a/tests/t.rs", "#[test]\nfn t() {\n    shared::get().unwrap();\n}\n");
    let real = "#[cfg(not(test))]\npub fn get() -> Option<u8> {\n    None\n}\n";
    let own = "pub struct Own;\nimpl Own {\n    pub fn unwrap(self) -> u8 {\n        0\n    }\n}\n#[cfg(test)]\npub fn get() -> Own {\n    Own\n}\n";
    for lib in [format!("{own}{real}"), real.to_owned()] {
        dir.write("shared/src/lib.rs", &lib);
        for (flags, count) in [(&["-p", "a"][..], 1), (&["-p", "a", "--all-targets"], 2)] {
            let out = dir.nagz(&[&["--types"], flags].concat());
            assert_eq!((nagz(&out), out.status.code()), (clippy_with(&dir, flags), Some(0)), "{flags:?}: {}", stderr(&out));
            assert_eq!(nagz(&out).len(), count, "{flags:?}");
        }
    }
}

/// `--types` runs cargo, which gets the flags on its `Cargo.lock` and the network.
#[test]
fn a_lock_file_that_is_not_there_is_refused_with_locked() {
    let dir = two("locked");
    for flag in ["--locked", "--frozen"] {
        let out = dir.nagz(&["--types", "-p", "a", flag]);
        assert_eq!(out.status.code(), Some(4), "{flag}: {}", stderr(&out));
        assert!(!dir.0.join("Cargo.lock").exists(), "{flag}");
    }
    assert_eq!(dir.nagz(&["--types", "-p", "a", "--offline"]).status.code(), Some(0));
    assert_eq!(dir.nagz(&["--types", "-p", "a", "--frozen"]).status.code(), Some(0));
}
