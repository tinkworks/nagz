//! `lint_change` against two full runs: on random workspaces and random edits, what the change adds is
//! exactly the head's full run minus the base's (#15).

use nagz::{Added, Cache, Config, Memory, lint_change, lint_located, subtract};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// xorshift64*: the same cases on every machine, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n as u64).unwrap_or(0)
    }
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }
}

const BODIES: &[&str] = &[
    "pub fn f(o: Option<u8>) -> u8 { o.unwrap() }\n",
    "pub fn g() -> u8 { todo!() }\n",
    "pub fn h(x: u8) -> u8 { dbg!(x) }\n",
    "pub fn r(x: u8) -> u8 { return x; }\n",
    "pub fn k(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8, g: u8, h: u8) -> u8 { a }\n",
    "pub struct S;\nimpl S {\n    pub fn m(o: Option<u8>) -> u8 {\n        o.unwrap()\n    }\n}\n",
    "pub fn quiet() {}\n",
    "pub unsafe fn u() {}\n",
    "unsafe trait U {}\npub struct V;\nimpl V {\n    pub unsafe fn m() {}\n}\n",
    "#[cfg(test)]\nmod tests {\n    fn t(o: Option<u8>) -> u8 { o.unwrap() }\n}\n",
    "use serde;\n",
    "macro_rules! dbg { ($e:expr) => { $e } }\n",
    // What a macro of another file, or of the other package, may use.
    "async fn nap() {}\npub fn z() { tap!(); }\n",
    "pub async fn rest() {}\npub fn z() { p::tap!(); }\n",
    "#[macro_export]\nmacro_rules! tap { () => { let _ = (nap, crate::rest); } }\n",
    "macro_rules! tap { () => { sip!() } }\n",
    "#[macro_export]\nmacro_rules! sip { () => { let _ = crate::rest; } }\n",
    // What loads a file that may be no target.
    "pub fn i() { include!(\"bin/tool.rs\"); }\n",
    "modules!(other common);\n",
    // What loads, or may load, a file that a build script's module is guessed to load.
    "pub mod n { include!(\"made/c.rs\"); }\n",
    "modules!(c);\n",
    "id! { mod z { include!(concat!(env!(\"OUT_DIR\"), \"/m.rs\")); } }\n",
    "include!(env!(\"LIST\"));\n",
    // What hands a function of std's on, what hides or takes that, and what calls it.
    "pub use std::time::Instant;\n",
    "pub struct Instant;\nimpl Instant {\n    pub fn now() {}\n}\n",
    "pub mod p { pub struct Instant; }\n",
    "pub fn t() { p::Instant::now(); println!(\"{:?}\", p::x::Instant::now()); }\n",
    // What one file defines and another calls by the name alone: a finding in the first.
    "macro_rules! lead { ($($t:tt)*) => { pub const Z: u8 = 01; $($t)* } }\n",
    "macro_rules! lead { ($($t:tt)*) => { pub const Z: u8 = 1; $($t)* } }\n",
    "lead! { pub fn l(o: Option<u8>) -> u8 { return o.unwrap(); } }\n",
    // And by a path.
    "macro_rules! lead { ($($t:tt)*) => { pub const Z: u8 = 03; $($t)* } }\npub(crate) use lead;\n",
    "macro_rules! lead { ($($t:tt)*) => { pub const Z: u8 = 3; $($t)* } }\npub(crate) use lead;\n",
    "crate::x::lead! { pub fn l(o: Option<u8>) -> u8 { return o.unwrap(); } }\n",
    "use crate::x::*;\nlead! { pub fn l(o: Option<u8>) -> u8 { return o.unwrap(); } }\n",
    "#[macro_export]\nmacro_rules! tail { () => { pub const Y: u8 = 04; } }\n",
    "crate::tail!();\n",
    // What the first package's library does with what the second gives it.
    "#[macro_export]\nmacro_rules! pass { ($($t:tt)*) => { $($t)* } }\n",
    "#[macro_export]\nmacro_rules! pass { ($($t:tt)*) => {} }\n",
    "p::pass! { pub const X: u8 = 05; }\n",
    // What writes a `mod`, for this file or another: what the file below inherits hangs on the definition.
    "macro_rules! hand { ($($i:item)*) => { $(#[allow(clippy::unwrap_used)] $i)* }; }\nmacro_rules! name { ($n:ident) => { mod $n; }; }\n",
    "macro_rules! hand { ($($i:item)*) => { $(#[cfg(test)] $i)* }; }\nmacro_rules! name { ($n:ident) => { #[allow(clippy::todo)] mod $n; }; }\n",
    "macro_rules! hand { ($($i:item)*) => { $($i)* }; }\npub(crate) use hand;\n",
    // What a build script may turn on, for a lint that says nothing where it doesn't.
    OLD,
    "#[cfg(docsrs)]\npub mod d {\n    pub mod d {}\n    pub unsafe fn u() {}\n    pub async fn rest() {}\n}\n",
];

const OLD: &str = "#[cfg(docsrs)]\n#[deprecated(since = \"x\")]\npub fn old() {}\n";

const HEADS: &[&str] = &[
    "",
    "",
    "#![allow(clippy::unwrap_used)]\n",
    "#![warn(clippy::todo)]\n",
    "#![warn(clippy::unused_async)]\n",
    "#![warn(clippy::cargo)]\n",
    "#![allow(clippy::lint_groups_priority)]\n",
    "#![warn(clippy::lint_groups_priority)]\n",
    "#![deny(clippy::dbg_macro)]\n",
    "#![cfg(test)]\n",
    "#![cfg_attr(test, allow(clippy::unwrap_used))]\n",
    "#![cfg(feature = \"on\")]\n",
];

const MODS: &[&str] = &[
    "",
    "mod x;\n",
    "#[cfg(test)]\nmod x;\n",
    "#[allow(clippy::todo)]\nmod x;\nmod y;\n",
    "#[path = \"p.rs\"]\nmod q;\n",
    "pub mod x;\n",
    "mod x;\npub use x::*;\n",
    "mod x;\n#[path = \"x.rs\"]\nmod again;\n",
    "mod common;\n",
    "macro_rules! lead { ($($t:tt)*) => { pub const Z: u8 = 02; $($t)* } }\nmod x;\nmod y;\n",
    "#[macro_use]\nmod x;\nmod y;\n",
    // By a macro of this file, of one before it, or by a path.
    "macro_rules! hand { ($($i:item)*) => { $(#[allow(clippy::unwrap_used)] $i)* }; }\nhand! { mod x; mod y; }\n",
    "#[macro_use]\nmod x;\nhand! { mod y; }\n",
    "#[macro_use]\nmod y;\nname!(x);\n",
    "hand! { mod x; }\n",
    "mod y;\ncrate::y::hand! { mod x; }\n",
    "#[path = \"../../src/y/x.rs\"]\nmod up;\n",
    "#[path = \"../src/p.rs\"]\nmod p;\n",
    "#[cfg(unix)]\nmod x;\n",
    "#[cfg(any(test, feature = \"on\"))]\npub mod x;\n",
    "#[cfg(all(not(test), feature = \"off\"))]\n#[path = \"p.rs\"]\nmod p;\n",
    "#[cfg(any(test, feature = \"off\"))]\n#[path = \"p.rs\"]\nmod p;\n",
    // What a build script wrote may load the files that no other `mod` does.
    "#[cfg(test)]\nmod made {\n    include!(concat!(env!(\"OUT_DIR\"), \"/m.rs\"));\n}\n",
    "#[allow(clippy::unwrap_used)]\nmod x {\n    include!(concat!(env!(\"OUT_DIR\"), \"/m.rs\"));\n}\n",
    "#[cfg(test)]\nmod x;\n#[cfg(test)]\ninclude!(concat!(env!(\"OUT_DIR\"), \"/m.rs\"));\n",
];

/// Build scripts, by the directories that they name.
const SCRIPTS: &[&str] = &[
    "fn main() {}\n",
    "fn main() { list(\"cases\"); }\n",
    "fn main() { list(\"src/y\"); }\n",
    "fn main() { list(root().join(\"src\").join(\"x\")); }\n",
    "fn main() { println!(\"cargo::rustc-cfg=docsrs\"); }\n",
];

/// Where a build script of `a` can be; the second is one only where the manifest names it.
const SCRIPT_PATHS: &[&str] = &["a/build.rs", "a/b/s.rs"];

const ROOTS: &[&str] = &[
    BY_PATTERN,
    ONE_PRIORITY,
    "[workspace]\nmembers = [\"a\", \"b\"]\n[workspace.lints.clippy]\nunwrap_used = \"warn\"\ntodo = \"warn\"\n",
    "[workspace]\nmembers = [\"a\", \"b\"]\n[workspace.lints.clippy]\nunwrap_used = \"warn\"\ntodo = \"deny\"\n",
    "[workspace]\nmembers = [\"a\", \"b\"]\n",
    "[workspace]\nmembers = [\"a\", \"b\"]\n[workspace.lints.clippy]\nunwrap_used = \"warn\"\ntodo = \"warn\"\n\
     [workspace.metadata.nagz]\nskip = [\"a/src/x\", \"a/src/p.rs\", \"a/tests\"]\n",
];

/// The members come by a pattern, and what is said of one manifest is a finding of each crate that turns it on.
const BY_PATTERN: &str = "[workspace]\nmembers = [\"*\"]\n[workspace.lints.clippy]\ncargo = { level = \"warn\", priority = -1 }\n";

/// One of [`BY_PATTERN`] with a finding of its own, by the levels of every crate.
const ONE_PRIORITY: &str =
    "[workspace]\nmembers = [\"*\"]\n[workspace.lints.clippy]\ncargo = \"warn\"\ntodo = \"allow\"\nunwrap_used = \"warn\"\n";

const PACKAGES: &[&str] = &[
    "[package]\nname = \"r\"\nversion = \"1.0.0\"\n[features]\nno-x = []\n[dependencies]\nw = \"*\"\n",
    "[package]\nname = \"s\"\n[features]\nuse-y = []\n[lints]\nworkspace = true\n",
    "[package]\nname = \"p\"\nedition = \"2021\"\n[lints]\nworkspace = true\n",
    "[package]\nname = \"p\"\n[lints]\nworkspace = true\n",
    "[package]\nname = \"p\"\n[lints.clippy]\nunwrap_used = \"allow\"\ntodo = \"warn\"\n",
    "[package]\nname = \"p\"\n",
    "[package]\nname = \"p\"\n[features]\ndefault = [\"on\"]\non = []\noff = []\n[lints]\nworkspace = true\n",
    "[package]\nname = \"p\"\n[features]\non = []\noff = []\n[lints]\nworkspace = true\n[[test]]\nname = \"it\"\nrequired-features = [\"on\"]\n",
    "[package]\nname = \"p\"\nedition = \"2024\"\nautobins = false\nautotests = false\n[lints]\nworkspace = true\n",
    "[package]\nname = \"p\"\n[lints]\nworkspace = true\n[[bin]]\nname = \"x\"\n",
    "[package]\nname = \"p\"\nbuild = \"b/s.rs\"\n[lints]\nworkspace = true\n",
    "[package]\nname = \"p\"\nbuild = [\"build.rs\", \"b/s.rs\"]\n[lints]\nworkspace = true\n",
    "[package]\nname = \"q\"\n[dev-dependencies]\np = { path = \"../a\", features = [\"off\", \"on\"] }\n",
];

/// The second package's manifests that name the first.
const NAMES_A: &[&str] = &[
    "[package]\nname = \"q\"\n[dependencies]\np = { path = \"../a\" }\n[lints.clippy]\nunused_async = \"warn\"\n",
    "[package]\nname = \"q\"\nedition = \"2021\"\n[dependencies]\np = { path = \"../a\" }\n",
    "[package]\nname = \"q\"\n[lints.clippy]\nunused_async = \"warn\"\n",
];

const CLIPPY: &[&str] = &["allow-unwrap-in-tests = true\n", "too-many-arguments-threshold = 10\n"];

/// The list at the root, which both packages take when they have no file of their own.
const LIST: &str = "disallowed-methods = [\"std::time::Instant::now\"]\n";

/// Every place a file can be, and what goes in it.
const RS: &[&str] = &[
    "a/src/lib.rs",
    "a/src/x.rs",
    "a/src/x/x.rs",
    "a/src/x/x/x.rs",
    "a/src/y/x.rs",
    "a/src/y/mod.rs",
    "a/src/p.rs",
    "a/src/q/x.rs",
    "a/tests/it.rs",
    "a/tests/other.rs",
    "a/tests/common/mod.rs",
    "a/src/bin/tool.rs",
    "a/src/made/c.rs",
    "a/src/x/made/c.rs",
    "a/cases/c.rs",
    "a/cases/x.rs",
    "b/src/main.rs",
    "b/src/x.rs",
];

fn rust(rng: &mut Rng) -> String {
    let mut text = rng.pick(HEADS).to_string();
    text += rng.pick(MODS);
    for _ in 0..rng.below(3) {
        text += rng.pick(BODIES);
    }
    text
}

fn workspace(rng: &mut Rng) -> BTreeMap<PathBuf, String> {
    let mut files = BTreeMap::new();
    files.insert(PathBuf::from("Cargo.toml"), rng.pick(ROOTS).to_string());
    for p in ["a", "b"] {
        files.insert(PathBuf::from(format!("{p}/Cargo.toml")), rng.pick(PACKAGES).to_string());
    }
    if rng.chance(40) {
        files.insert(PathBuf::from("b/Cargo.toml"), rng.pick(NAMES_A).to_string());
    }
    if rng.chance(30) {
        files.insert(PathBuf::from("a/clippy.toml"), rng.pick(CLIPPY).to_string());
    }
    if rng.chance(50) {
        files.insert(PathBuf::from("clippy.toml"), LIST.to_string());
    }
    for path in RS {
        if rng.chance(70) {
            files.insert(PathBuf::from(path), rust(rng));
        }
    }
    for path in SCRIPT_PATHS {
        if rng.chance(60) {
            files.insert(PathBuf::from(path), rng.pick(SCRIPTS).to_string());
        }
    }
    if rng.chance(30) {
        // A file that a test loads through a second one, which leads out of the test's directory.
        files.insert(PathBuf::from("a/tests/it.rs"), "#![allow(clippy::unwrap_used)]\nmod common;\n".to_string());
        files.insert(PathBuf::from("a/tests/common/mod.rs"), "#[path = \"../../src/y/x.rs\"]\nmod up;\n".to_string());
        files.insert(PathBuf::from("a/src/y/x.rs"), format!("{}{}", rng.pick(MODS), BODIES[0]));
    }
    files
}

fn edit(rng: &mut Rng, base: &BTreeMap<PathBuf, String>) -> BTreeMap<PathBuf, String> {
    let mut head = base.clone();
    for _ in 0..=rng.below(3) {
        match rng.below(13) {
            0 => {
                head.insert(PathBuf::from("Cargo.toml"), rng.pick(ROOTS).to_string());
            }
            1 => {
                head.insert(PathBuf::from(format!("{}/Cargo.toml", rng.pick(&["a", "b"]))), rng.pick(PACKAGES).to_string());
            }
            2 => {
                if rng.chance(20) && head.remove(&PathBuf::from("clippy.toml")).is_none() {
                    head.insert(PathBuf::from("clippy.toml"), LIST.to_string());
                }
                if head.remove(&PathBuf::from("a/clippy.toml")).is_none() {
                    head.insert(PathBuf::from("a/clippy.toml"), rng.pick(CLIPPY).to_string());
                }
            }
            3 => {
                head.remove(&PathBuf::from(rng.pick(RS)));
            }
            6..=8 => {
                // Only the module declarations change: what the files below inherit does.
                let present: Vec<PathBuf> = head.keys().filter(|p| p.extension().is_some_and(|e| e == "rs")).cloned().collect();
                let Some(path) = present.get(rng.below(present.len().max(1))).cloned() else { continue };
                let mods = rng.pick(MODS);
                if let Some(text) = head.get_mut(&path) {
                    if rng.chance(50) {
                        // The attributes on its `mod`s go: the files below lose what they inherited.
                        *text = text.replace("#[allow(clippy::todo)]\n", "").replace("#[allow(clippy::unwrap_used)]\n", "");
                    } else if !text.starts_with("#!") {
                        text.insert_str(0, mods);
                    }
                }
            }
            10 => {
                let path = PathBuf::from(rng.pick(SCRIPT_PATHS));
                if rng.chance(30) {
                    head.remove(&path);
                } else {
                    head.insert(path, rng.pick(SCRIPTS).to_string());
                }
            }
            9 => {
                // Only what a test hands down changes.
                head.insert(PathBuf::from("a/tests/it.rs"), format!("{}mod common;\n", rng.pick(HEADS)));
            }
            4 | 5 => {
                // A line added above what's there: every finding below moves, none is new.
                let path = PathBuf::from(rng.pick(RS));
                if let Some(text) = head.get_mut(&path) {
                    text.insert_str(0, "\n// moved\n");
                }
            }
            _ => {
                head.insert(PathBuf::from(rng.pick(RS)), rust(rng));
            }
        }
    }
    head
}

fn memory(files: &BTreeMap<PathBuf, String>) -> Memory {
    Memory::new(files.iter().map(|(p, t)| (p.clone(), t.as_bytes().to_vec())))
}

/// A finding that a change adds: its path, line, column, lint and item, and how many the base and the head have.
type Row = (String, u32, u32, String, String, usize, usize);

fn sorted(mut added: Vec<Added>) -> Vec<Row> {
    let mut out: Vec<_> = added
        .drain(..)
        .map(|a| (a.at.path, a.at.finding.line, a.at.finding.column, a.at.finding.lint.name().to_string(), a.at.item, a.base, a.head))
        .collect();
    out.sort();
    out
}

/// The cases and the seed: on a pull request 160 at a fixed seed; with `NAGZ_PROPS=weekly`, 4,000 at a random one, as
/// the weekly property tests (`tests/props`). `PBT_SEED` sets the seed, to replay a failure.
fn cases_and_seed() -> (usize, u64) {
    let weekly = std::env::var("NAGZ_PROPS").is_ok_and(|v| v == "weekly");
    let fixed = std::env::var("PBT_SEED").ok().and_then(|s| s.parse().ok());
    let random = || {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        u64::try_from(now.as_nanos() & u128::from(u64::MAX)).unwrap_or(1)
    };
    // xorshift never leaves 0.
    let seed = fixed.unwrap_or_else(|| if weekly { random() } else { 0x9E37_79B9_7F4A_7C15 }).max(1);
    (if weekly { 4_000 } else { 160 }, seed)
}

/// An edit of an edited workspace, this many times before a new one: the head's full run is the next base's, and the
/// changes pile up into workspaces that one edit doesn't make.
const CHAIN: usize = 4;

#[test]
fn a_change_adds_exactly_what_the_full_runs_differ_by() {
    let (cases, seed) = cases_and_seed();
    changes_and_full_runs(cases, seed, &[]);
}

/// The same with `--skip`, which leaves out a file only when no crate has it: a change that isn't in the crate's package can
/// decide that. Two of the paths hold files that crates load, by a `mod` or a `#[path]`, in some of the workspaces only.
#[test]
fn a_change_adds_exactly_what_the_full_runs_differ_by_with_paths_skipped() {
    let (cases, seed) = cases_and_seed();
    changes_and_full_runs(cases / 2, seed, &["a/src/x", "a/src/p.rs", "a/tests", "b/src"]);
}

/// The files of `a` that `b` may name in a macro, from `a/src`, and what more may be in one: macros that count for the calls in the
/// others when something names their file, and such calls.
const NAMED_BY_B: &[&str] = &[
    "bin/tool.rs",
    "y/x.rs",
    "x/x.rs",
    "made/c.rs",
    "p.rs",
    "q/x.rs",
    "../cases/c.rs",
    "../cases/x.rs",
    "../tests/other.rs",
    "../tests/it.rs",
    "../tests/common/mod.rs",
];
const MACROS: &[&str] = &[
    OWN_DBG,
    "macro_rules! d { ($e:expr) => { $e } }\n",
    "use std::dbg as d;\npub fn h(v: u8) -> u8 { d!(v) }\n",
    BODIES[2],
    // Of another file only what a `#[macro_use]` hands on.
    "macro_rules! dbg { ($e:expr) => { $e } }\n",
    HANDS_ON,
];
const HANDS_ON: &str = "#[macro_use]\nmod zz;\n";

/// The package `b`, which names files of `a`.
fn naming(rng: &mut Rng, files: &[&str]) -> BTreeMap<PathBuf, String> {
    let names = (0..rng.below(3)).map(|_| format!("loads!(\"../../a/src/{}\");\n", rng.pick(files))).collect();
    BTreeMap::from([(PathBuf::from("b/Cargo.toml"), NAMES_A[1].to_string()), (PathBuf::from("b/src/main.rs"), names)])
}

/// A random workspace with [`MACROS`], and an edit of its package `a`.
fn named_by_b(rng: &mut Rng) -> [BTreeMap<PathBuf, String>; 2] {
    let of_a: Vec<&str> = RS.iter().copied().filter(|path| path.starts_with("a/")).collect();
    let more = |rng: &mut Rng, files: &mut BTreeMap<PathBuf, String>| {
        files.entry(PathBuf::from(rng.pick(&of_a))).or_default().push_str(rng.pick(MACROS));
    };
    let mut base = workspace(rng);
    if rng.chance(60) {
        base.insert(PathBuf::from("a/Cargo.toml"), PACKAGES[5].to_string());
    }
    base.retain(|path, _| !path.starts_with("b"));
    let b = naming(rng, NAMED_BY_B);
    base.extend(b.clone());
    for _ in 0..rng.below(4) {
        more(rng, &mut base);
    }
    let mut head = edit(rng, &base);
    if rng.chance(50) {
        more(rng, &mut head);
    }
    head.retain(|path, _| !path.starts_with("b"));
    head.extend(b);
    [base, head]
}

/// Files with [`MACROS`] alone, some of which are no target or no crate's, and another text for one of them.
fn few_files(rng: &mut Rng) -> [BTreeMap<PathBuf, String>; 2] {
    const FILES: &[&str] = &["a/src/x.rs", "a/src/old.rs", "a/src/bin/tool.rs", "a/tests/other.rs"];
    let text = |rng: &mut Rng| (0..rng.below(3)).map(|_| rng.pick(MACROS)).collect::<String>();
    let mut base = naming(rng, &["bin/tool.rs", "../tests/other.rs"]);
    base.insert(PathBuf::from("Cargo.toml"), format!("{}dbg_macro = \"warn\"\n", ROOTS[0]));
    base.insert(PathBuf::from("a/Cargo.toml"), PACKAGES[5].to_string());
    base.insert(PathBuf::from("a/src/lib.rs"), "mod x;\n".to_string());
    base.extend(FILES.iter().map(|path| (PathBuf::from(path), text(rng))));
    let mut head = base.clone();
    head.insert(PathBuf::from(rng.pick(FILES)), text(rng));
    [base, head]
}

/// #142: a package that the change doesn't reach names files of the one that it does.
#[test]
fn a_change_adds_what_the_full_runs_differ_by_when_an_unread_package_names_files() {
    let (cases, seed) = cases_and_seed();
    for (cases, skip) in [(cases, &[][..]), (cases / 2, &["a/src/x", "a/src/p.rs", "a/tests"])] {
        eprintln!("change test, files named by b: {cases} cases, skip {skip:?}, PBT_SEED={seed}");
        let mut rng = Rng(seed);
        let mut config = Config::with_every_preview();
        config.skip = skip.iter().map(PathBuf::from).collect();
        for case in 0..cases {
            // Few files make more of the cases where one of them decides.
            let [base, head] = if rng.chance(50) { few_files(&mut rng) } else { named_by_b(&mut rng) };
            let [scoped, full] = scoped_and_full(&config, &base, &head);
            assert_eq!(scoped, full, "seed {seed}, case {case}\nbase {base:#?}\nhead {head:#?}");
        }
    }
}

/// Only a build script changes, whatever its name: what it sets decides what is under a `cfg` in files that don't change. Random
/// edits of the whole workspace seldom do that alone.
#[test]
fn a_change_adds_what_the_full_runs_differ_by_when_only_a_build_script_changes() {
    let (cases, seed) = cases_and_seed();
    eprintln!("change test, build scripts: {cases} cases, PBT_SEED={seed}");
    let (mut rng, config) = (Rng(seed), Config::with_every_preview());
    let with_a_script: Vec<&str> = PACKAGES.iter().copied().filter(|text| text.contains("build = ")).chain([PACKAGES[0]]).collect();
    for case in 0..cases {
        let mut base = workspace(&mut rng);
        base.insert(PathBuf::from("a/Cargo.toml"), rng.pick(&with_a_script).to_string());
        base.entry(PathBuf::from(rng.pick(&["a/src/lib.rs", "a/src/x.rs", "a/tests/it.rs"]))).or_default().push_str(OLD);
        let mut head = base.clone();
        head.insert(PathBuf::from(rng.pick(SCRIPT_PATHS)), rng.pick(SCRIPTS).to_string());
        let [scoped, full] = scoped_and_full(&config, &base, &head);
        assert_eq!(scoped, full, "seed {seed}, case {case}\nbase {base:#?}\nhead {head:#?}");
    }
}

/// What is said of the manifests is a finding of every crate that turns it on, also of one that the change doesn't reach. A third package
/// comes and goes by the pattern in the root's manifest, which doesn't change.
#[test]
fn a_change_adds_what_the_full_runs_differ_by_when_members_come_and_go() {
    let (cases, seed) = cases_and_seed();
    let cases = cases / 2;
    eprintln!("change test, members: {cases} cases, PBT_SEED={seed}");
    let (mut rng, config) = (Rng(seed), Config::with_every_preview());
    let third = |rng: &mut Rng, files: &mut BTreeMap<PathBuf, String>| {
        files.retain(|path, _| !path.starts_with("c"));
        if rng.chance(60) {
            files.insert(PathBuf::from("c/Cargo.toml"), rng.pick(PACKAGES).replace("name = \"", "name = \"c"));
            files.insert(PathBuf::from(rng.pick(&["c/src/lib.rs", "c/tests/t.rs"])), rng.pick(HEADS).to_string());
        }
    };
    for case in 0..cases {
        let mut base = workspace(&mut rng);
        base.insert(PathBuf::from("Cargo.toml"), rng.pick(&[BY_PATTERN, ONE_PRIORITY, "[workspace]\nmembers = [\"*\"]\n"]).to_string());
        third(&mut rng, &mut base);
        let mut head = if rng.chance(50) { edit(&mut rng, &base) } else { base.clone() };
        third(&mut rng, &mut head);
        let [scoped, full] = scoped_and_full(&config, &base, &head);
        assert_eq!(scoped, full, "seed {seed}, case {case}\nbase {base:#?}\nhead {head:#?}");
    }
}

/// A new member has the old findings of the others too, which were there before it.
#[test]
fn a_new_member_adds_what_is_said_of_its_own_manifest_alone() {
    let package =
        |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"1.0.0\"\n[features]\nno-{name} = []\n[lints]\nworkspace = true\n");
    let mut was = BTreeMap::from([(PathBuf::from("Cargo.toml"), BY_PATTERN.replace('*', "crates/*"))]);
    for name in ["a", "c"] {
        was.insert(PathBuf::from(format!("crates/{name}/Cargo.toml")), package(name));
        was.insert(PathBuf::from(format!("crates/{name}/src/lib.rs")), String::new());
    }
    let mut now = was.clone();
    now.insert(PathBuf::from("crates/new/Cargo.toml"), package("new"));
    now.insert(PathBuf::from("crates/new/src/lib.rs"), String::new());
    let [scoped, full] = both_ways(&was, &now);
    assert_eq!(scoped, full);
    assert!(!scoped.is_empty() && scoped.iter().all(|at| at.starts_with("crates/new/Cargo.toml:")), "{scoped:?}");
}

/// A group in the root's manifest with the priority of a lint is there before a member that comes by the pattern (#435), and is new when
/// the new member has it at another level: then it is shown at both, as a change says how many a place has and not which.
#[test]
fn a_new_member_adds_what_is_said_of_the_root_s_manifest_only_at_a_level_of_its_own() {
    let root = "[workspace]\nmembers = [\"crates/*\"]\n[workspace.lints.rust]\nunused = \"warn\"\ndead_code = \"allow\"\n";
    let package = |name: &str| {
        let manifest = format!("[package]\nname = \"{name}\"\n[lints]\nworkspace = true\n");
        (PathBuf::from(format!("crates/{name}/Cargo.toml")), manifest)
    };
    let was = BTreeMap::from([
        (PathBuf::from("Cargo.toml"), root.to_string()),
        package("a"),
        (PathBuf::from("crates/a/src/lib.rs"), String::new()),
    ]);
    let full = lint_located(&memory(&was), &Config::with_every_preview(), &mut Cache::default(), 1);
    assert_eq!(full.len(), 1, "the finding is there before the change");
    for (head, want) in [("", vec![]), ("#![warn(clippy::lint_groups_priority)]\n", vec!["Cargo.toml:clippy::lint_groups_priority"; 2])] {
        let mut now = was.clone();
        now.extend([package("new"), (PathBuf::from("crates/new/src/lib.rs"), head.to_string())]);
        assert_eq!(both_ways(&was, &now), [want.clone(), want], "{head}");
    }
}

/// Only a crate that the change doesn't reach turns the lint on.
#[test]
fn a_feature_is_a_finding_of_a_crate_of_another_package() {
    let manifest = |name: &str, more: &str| (PathBuf::from(format!("{name}/Cargo.toml")), format!("[package]\nname = \"{name}\"\n{more}"));
    let was = BTreeMap::from([
        (PathBuf::from("Cargo.toml"), "[workspace]\nmembers = [\"a\", \"b\"]\n".to_string()),
        manifest("a", ""),
        (PathBuf::from("a/src/lib.rs"), "#![warn(clippy::negative_feature_names)]\n".to_string()),
        manifest("b", ""),
        (PathBuf::from("b/src/lib.rs"), String::new()),
    ]);
    let mut now = was.clone();
    now.extend([manifest("b", "[features]\nno-x = []\n")]);
    let want = ["b/Cargo.toml:clippy::negative_feature_names".to_string()];
    assert_eq!(both_ways(&was, &now), [want.clone(), want]);
}

/// Each of `cases` edits, linted as a change and by two full runs, with `skip` left out.
fn changes_and_full_runs(cases: usize, seed: u64, skip: &[&str]) {
    // Shown when a lint panics too, where no assert message carries it: `PBT_SEED={seed}` replays the run.
    eprintln!("change test: {cases} cases, skip {skip:?}, PBT_SEED={seed}");
    let mut rng = Rng(seed);
    let mut config = Config::with_every_preview();
    config.skip = skip.iter().map(PathBuf::from).collect();
    let mut last: Option<(BTreeMap<PathBuf, String>, Vec<_>)> = None;
    for case in 0..cases {
        // A full run with a cache of its own, which nothing else reads: the head's is the next case's base's.
        let full_run = |files: &Memory| lint_located(files, &config, &mut Cache::default(), 1);
        let (before, full_before) = last.take().filter(|_| case % CHAIN != 0).unwrap_or_else(|| {
            let before = workspace(&mut rng);
            let full = full_run(&memory(&before));
            (before, full)
        });
        let after = edit(&mut rng, &before);
        let changed: Vec<PathBuf> = before
            .keys()
            .chain(after.keys())
            .filter(|p| before.get(*p) != after.get(*p))
            .cloned()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let (base, head) = (memory(&before), memory(&after));
        let full_after = full_run(&head);
        let full = subtract(&full_before, &full_after);
        let mut cache = Cache::default();
        let scoped = lint_change(&base, &head, &changed, &config, &mut cache, 2);
        let at = format!("seed {seed}, case {case}");
        assert_eq!(sorted(scoped.added), sorted(full), "{at}: changed {changed:?}\nbase {before:#?}\nhead {after:#?}");
        // A second run answers from the cache and agrees.
        let again = lint_change(&base, &head, &changed, &config, &mut cache, 2);
        assert_eq!(again.hits, again.base_files + again.head_files, "{at}");
        last = Some((after, full_after));
    }
}

#[test]
fn moving_a_finding_down_adds_nothing_and_a_new_one_is_added() {
    let base = BTreeMap::from([
        (
            PathBuf::from("Cargo.toml"),
            "[package]\nname = \"a\"\n[lints]\nworkspace = true\n[workspace.lints.clippy]\nunwrap_used = \"warn\"\n".to_string(),
        ),
        (PathBuf::from("src/lib.rs"), "mod m;\n".to_string()),
        (PathBuf::from("src/m.rs"), BODIES[0].to_string()),
    ]);
    let mut head = base.clone();
    head.insert(PathBuf::from("src/m.rs"), format!("\n\n{}pub fn n(o: Option<u8>) -> u8 {{ o.unwrap() }}\n", BODIES[0]));
    let change =
        lint_change(&memory(&base), &memory(&head), &[PathBuf::from("src/m.rs")], &Config::with_every_preview(), &mut Cache::default(), 1);
    let got: Vec<_> = change.added.iter().map(|a| (a.at.item.as_str(), a.at.finding.line)).collect();
    assert_eq!(got, [("n", 4)]);
    assert_eq!((change.base_files, change.head_files), (1, 1), "src/lib.rs is read for the module tree, not linted");
}

#[test]
fn a_mod_dropped_from_the_head_is_found_by_the_base_side_s_walk() {
    // Only the base's `mod y;` leads, by a `#[path]` out of its package, to b/src/y.rs, and its allow covered the file.
    // The head's walk from a/src/x.rs doesn't reach it, nothing under a does: only a walk of the base finds the file.
    let member = "[package]\nname = \"N\"\n[lints]\nworkspace = true\n";
    let base = BTreeMap::from([
        (PathBuf::from("Cargo.toml"), "[workspace]\nmembers = [\"a\", \"b\"]\n[workspace.lints.clippy]\ntodo = \"warn\"\n".to_string()),
        (PathBuf::from("a/Cargo.toml"), member.replace('N', "a")),
        (PathBuf::from("b/Cargo.toml"), member.replace('N', "b")),
        (PathBuf::from("a/src/lib.rs"), "mod x;\n".to_string()),
        (PathBuf::from("a/src/x.rs"), "#[allow(clippy::todo)]\n#[path = \"../../b/src/y.rs\"]\nmod y;\n".to_string()),
        (PathBuf::from("b/src/lib.rs"), "\n".to_string()),
        (PathBuf::from("b/src/y.rs"), BODIES[1].to_string()),
    ]);
    let mut head = base.clone();
    head.insert(PathBuf::from("a/src/x.rs"), "\n".to_string());
    let change = lint_change(
        &memory(&base),
        &memory(&head),
        &[PathBuf::from("a/src/x.rs")],
        &Config::with_every_preview(),
        &mut Cache::default(),
        1,
    );
    let got: Vec<_> = change.added.iter().map(|a| (a.at.path.as_str(), a.at.item.as_str())).collect();
    assert_eq!(got, [("b/src/y.rs", "g")]);
}

/// #123: a macro of another file says whether a loop over one element is a finding, in a file that the change leaves as it is.
#[test]
fn a_macro_that_no_longer_jumps_adds_the_findings_of_its_callers() {
    let m = |body: &str| format!("macro_rules! each {{ ($x:expr) => {{ {body} }} }}\n");
    let base = BTreeMap::from([
        (PathBuf::from("Cargo.toml"), "[package]\nname = \"a\"\nedition = \"2024\"\n".to_string()),
        (PathBuf::from("src/lib.rs"), "#[macro_use]\nmod m;\npub mod n;\n".to_string()),
        (PathBuf::from("src/m.rs"), m("for i in 0..$x {}")),
        (PathBuf::from("src/n.rs"), "pub fn f(a: u8) { for x in [a] { each!(x); } }\n".to_string()),
    ]);
    let mut head = base.clone();
    head.insert(PathBuf::from("src/m.rs"), m("g($x)"));
    let added = |from, to| {
        let changed = [PathBuf::from("src/m.rs")];
        let change = lint_change(&memory(from), &memory(to), &changed, &Config::with_every_preview(), &mut Cache::default(), 1);
        change.added.into_iter().map(|a| (a.at.path, a.at.finding.lint.name())).collect::<Vec<_>>()
    };
    assert_eq!(added(&base, &head), [("src/n.rs".to_string(), "clippy::single_element_loop")]);
    assert_eq!(added(&head, &base), []);
}

#[test]
fn an_allow_dropped_from_a_mod_adds_the_findings_of_the_file_below() {
    let root = "[package]\nname = \"a\"\n[lints]\nworkspace = true\n[workspace.lints.clippy]\ntodo = \"warn\"\n";
    let base = BTreeMap::from([
        (PathBuf::from("Cargo.toml"), root.to_string()),
        (PathBuf::from("src/lib.rs"), "mod x;\n".to_string()),
        (PathBuf::from("src/x.rs"), "#[allow(clippy::todo)]\nmod y;\n".to_string()),
        (PathBuf::from("src/x/y.rs"), BODIES[1].to_string()),
    ]);
    let mut head = base.clone();
    head.insert(PathBuf::from("src/x.rs"), "mod y;\n".to_string());
    let change =
        lint_change(&memory(&base), &memory(&head), &[PathBuf::from("src/x.rs")], &Config::with_every_preview(), &mut Cache::default(), 1);
    let got: Vec<_> = change.added.iter().map(|a| (a.at.path.as_str(), a.at.item.as_str())).collect();
    assert_eq!(got, [("src/x/y.rs", "g")]);
}

#[test]
fn a_changed_path_attribute_reaches_the_whole_package() {
    let root = "[package]\nname = \"a\"\n[lints]\nworkspace = true\n[workspace.lints.clippy]\ntodo = \"warn\"\n";
    let base = BTreeMap::from([
        (PathBuf::from("Cargo.toml"), root.to_string()),
        (PathBuf::from("src/lib.rs"), "mod x;\n".to_string()),
        (PathBuf::from("src/x.rs"), "#[allow(clippy::todo)]\n#[path = \"z.rs\"]\nmod q;\n".to_string()),
        (PathBuf::from("src/z.rs"), BODIES[1].to_string()),
    ]);
    let mut head = base.clone();
    head.insert(PathBuf::from("src/x.rs"), "#[path = \"z.rs\"]\nmod q;\n".to_string());
    let change =
        lint_change(&memory(&base), &memory(&head), &[PathBuf::from("src/x.rs")], &Config::with_every_preview(), &mut Cache::default(), 1);
    let got: Vec<_> = change.added.iter().map(|a| (a.at.path.as_str(), a.at.item.as_str())).collect();
    assert_eq!(got, [("src/z.rs", "g")]);
}

#[test]
fn a_module_reached_through_a_path_hands_down_to_the_files_beside_it() {
    let root = "[package]\nname = \"a\"\n[lints]\nworkspace = true\n[workspace.lints.clippy]\ntodo = \"warn\"\n";
    let base = BTreeMap::from([
        (PathBuf::from("Cargo.toml"), root.to_string()),
        (PathBuf::from("src/lib.rs"), "#[path = \"imp/unix.rs\"]\nmod imp;\n".to_string()),
        (PathBuf::from("src/imp/unix.rs"), "#![allow(clippy::todo)]\nmod helpers;\n".to_string()),
        (PathBuf::from("src/imp/helpers.rs"), BODIES[1].to_string()),
    ]);
    let mut head = base.clone();
    head.insert(PathBuf::from("src/imp/unix.rs"), "mod helpers;\n".to_string());
    let change = lint_change(
        &memory(&base),
        &memory(&head),
        &[PathBuf::from("src/imp/unix.rs")],
        &Config::with_every_preview(),
        &mut Cache::default(),
        1,
    );
    let got: Vec<_> = change.added.iter().map(|a| (a.at.path.as_str(), a.at.item.as_str())).collect();
    assert_eq!(got, [("src/imp/helpers.rs", "g")]);
}

/// #66: `a/src/bin/x.rs` is no target of `a`, whose files are the only ones that the change reaches, and `b` loads it.
#[test]
fn a_file_that_only_another_package_loads_is_linted() {
    let off = "[package]\nname = \"a\"\nedition = \"2024\"\nautobins = false\n[lints.clippy]\nunwrap_used = \"warn\"\n";
    let other = "[package]\nname = \"b\"\nedition = \"2024\"\n[lints.clippy]\nunwrap_used = \"warn\"\n";
    for (lib, added) in [
        ("#[path = \"../../a/src/bin/x.rs\"]\npub mod x;\n", 1),
        ("pub mod x { include!(\"../../a/src/bin/x.rs\"); }\n", 1),
        ("pub fn quiet() {}\n", 0),
    ] {
        let files = [
            ("Cargo.toml", "[workspace]\nmembers = [\"a\", \"b\"]\n"),
            ("a/Cargo.toml", off),
            ("a/src/lib.rs", ""),
            ("a/src/bin/x.rs", ""),
            ("b/Cargo.toml", other),
            ("b/src/lib.rs", lib),
        ];
        let base: BTreeMap<PathBuf, String> = files.iter().map(|(p, t)| (PathBuf::from(p), t.to_string())).collect();
        let mut head = base.clone();
        head.insert(PathBuf::from("a/src/bin/x.rs"), BODIES[0].to_string());
        let changed = [PathBuf::from("a/src/bin/x.rs")];
        let change = lint_change(&memory(&base), &memory(&head), &changed, &Config::with_every_preview(), &mut Cache::default(), 1);
        let full = lint_located(&memory(&head), &Config::with_every_preview(), &mut Cache::default(), 1);
        assert_eq!((change.added.len(), change.head_files, full.len()), (added, added, added), "{lib}");
    }
}

/// #66: `src/bin/x.rs` is no target, and becomes a crate's by what another file says or by which files there are.
#[test]
fn a_file_that_is_no_target_counts_from_the_change_that_loads_it() {
    let manifest = |more: &str| format!("[package]\nname = \"a\"\n{more}[lints.clippy]\nunwrap_used = \"warn\"\n");
    let added = |more: &str, base: &[(&str, &str)], changed: &str, to: Option<&str>| {
        let base: BTreeMap<PathBuf, String> =
            base.iter().map(|(p, t)| (PathBuf::from(p), t.to_string())).chain([(PathBuf::from("Cargo.toml"), manifest(more))]).collect();
        let mut head = base.clone();
        match to {
            Some(text) => head.insert(PathBuf::from(changed), text.to_string()),
            None => head.remove(&PathBuf::from(changed)),
        };
        let change =
            lint_change(&memory(&base), &memory(&head), &[PathBuf::from(changed)], &Config::with_every_preview(), &mut Cache::default(), 1);
        change.added.iter().map(|a| a.at.path.clone()).collect::<Vec<_>>()
    };
    let off = "edition = \"2024\"\nautobins = false\n";
    let files = [("src/lib.rs", "mod m;\n"), ("src/m.rs", ""), ("src/bin/x.rs", "mod h;\n"), ("src/bin/h.rs", BODIES[0])];
    assert_eq!(added(off, &files, "src/m.rs", Some("mod n { include!(\"bin/x.rs\"); }\n")), ["src/bin/h.rs"]);
    assert_eq!(added(off, &files, "src/m.rs", Some("pub fn quiet() {}\n")), [""; 0]);
    // Edition 2015: `b` is `src/b.rs` until there is a `src/bin/b.rs`, and `src/main.rs` when there is neither.
    let named = "[[bin]]\nname = \"b\"\n";
    let files = [("src/b.rs", "#![allow(clippy::unwrap_used)]\nmod h;\n"), ("src/h.rs", BODIES[0]), ("src/main.rs", BODIES[0])];
    assert_eq!(added(named, &files, "src/bin/b.rs", Some("fn main() {}\n")), ["src/h.rs"]);
    assert_eq!(added(named, &files, "src/b.rs", None), ["src/h.rs", "src/main.rs"]);
}

/// `lint_change` from `was` to `now`.
fn change_of(config: &Config, was: &BTreeMap<PathBuf, String>, now: &BTreeMap<PathBuf, String>) -> nagz::Change {
    let changed: std::collections::BTreeSet<PathBuf> =
        was.keys().chain(now.keys()).filter(|p| was.get(*p) != now.get(*p)).cloned().collect();
    let changed: Vec<PathBuf> = changed.into_iter().collect();
    lint_change(&memory(was), &memory(now), &changed, config, &mut Cache::default(), 1)
}

/// What `lint_change` adds from `was` to `now`, and the difference of the full runs, as [`sorted`] has them.
fn scoped_and_full(config: &Config, was: &BTreeMap<PathBuf, String>, now: &BTreeMap<PathBuf, String>) -> [Vec<Row>; 2] {
    let full = |files| lint_located(&memory(files), config, &mut Cache::default(), 1);
    [sorted(change_of(config, was, now).added), sorted(subtract(&full(was), &full(now)))]
}

/// [`scoped_and_full`], each finding as `file:lint`.
fn both_ways(was: &BTreeMap<PathBuf, String>, now: &BTreeMap<PathBuf, String>) -> [Vec<String>; 2] {
    scoped_and_full(&Config::with_every_preview(), was, now).map(|added| {
        let mut all: Vec<String> = added.into_iter().map(|(path, _, _, lint, ..)| format!("{path}:{lint}")).collect();
        all.sort();
        all
    })
}

/// A crate `a` with the macros of `ext`, which names `inner`, and of `pm`, which is written with `code`.
fn with_macros(files: &[(&str, &str)]) -> BTreeMap<PathBuf, String> {
    let package = |name: &str, more: &str| format!("[package]\nname = \"{name}\"\nedition = \"2024\"\n{more}");
    let mut all: BTreeMap<PathBuf, String> = [
        (
            "a/Cargo.toml",
            package("a", "[dependencies]\next.path = \"../ext\"\npm.path = \"../pm\"\n[lints.clippy]\nunused_async = \"warn\"\n[lints.rust]\ndead_code = \"allow\"\n"),
        ),
        ("ext/Cargo.toml", package("ext", "[dependencies]\ninner.path = \"../inner\"\n")),
        ("inner/Cargo.toml", package("inner", "")),
        ("pm/Cargo.toml", package("pm", "[lib]\nproc-macro = true\n[dependencies]\ncode.path = \"../code\"\n")),
        ("code/Cargo.toml", package("code", "")),
    ]
    .map(|(path, text)| (PathBuf::from(path), text))
    .into();
    all.insert(PathBuf::from("Cargo.toml"), "[workspace]\nmembers = [\"a\"]\n".to_string());
    for path in ["ext/src/lib.rs", "inner/src/lib.rs", "pm/src/lib.rs", "code/src/lib.rs"] {
        all.insert(PathBuf::from(path), String::new());
    }
    all.extend(files.iter().map(|(path, text)| (PathBuf::from(path), text.to_string())));
    all
}

/// A macro that stops to use a name adds a finding in a file that didn't change: of its crate, or of a package that depends on it.
#[test]
fn a_macro_that_changes_adds_a_finding_in_the_files_that_call_it() {
    let one = |lib: &'static str, path: &'static str, was: &'static str, now: &'static str, finding: &str| {
        let of = |text| with_macros(&[("a/src/lib.rs", lib), (path, text)]);
        let [scoped, full] = both_ways(&of(was), &of(now));
        assert_eq!(full, [finding], "{path}: {was}");
        assert_eq!(scoped, full, "{path}: {was}");
        let [scoped, full] = both_ways(&of(now), &of(was));
        // What the macro's own text has is another lint's.
        assert!(scoped == full && full.iter().all(|found| found.starts_with(path)), "{path}: {was}, back: {full:?}");
    };
    let (f, e) = ("a/src/lib.rs:clippy::unused_async", "a/src/lib.rs:clippy::manual_non_exhaustive");
    let empty = "#[macro_export] macro_rules! m { () => { let _ = 1; } }\n";
    let uses = "#[macro_export] macro_rules! m { () => { let _ = crate::f; } }\n";
    let public = "pub async fn f() {}\npub fn b() { ext::m!(); }\n";
    // Of its own crate, by a file that another finds by its name.
    one("#[macro_use] mod m;\nasync fn f() {}\npub fn b() { m!(); }\n", "a/src/m.rs", uses, empty, f);
    one("#[macro_use] mod m;\npub async fn f() {}\npub fn b() { m!(); }\n", "a/src/m.rs", uses, empty, f);
    for lib in [public, "async fn f() {}\npub fn b() { ext::m!(); }\n"] {
        one(lib, "ext/src/lib.rs", uses, empty, f);
        // Of one that the crate itself doesn't name, and in a file of its own.
        one(lib, "inner/src/lib.rs", uses, empty, f);
        one(lib, "ext/src/more.rs", uses, empty, f);
    }
    let builds = "#[macro_export] macro_rules! m { () => { let _ = crate::E::__H; } }\n";
    one("pub enum E { A, #[doc(hidden)] __H }\npub fn b() { ext::m!(); }\n", "ext/src/lib.rs", builds, empty, e);
    // What a proc macro writes, in its package and in one that it depends on.
    let writes = "#[proc_macro_attribute] pub fn m(_: T, i: T) -> T { \"let _ = crate::f;\".parse() }\n";
    let not = "#[proc_macro_attribute] pub fn m(_: T, i: T) -> T { \"let _ = 1;\".parse() }\n";
    one("pub async fn f() {}\npub fn b() { pm::m!(); }\n", "pm/src/lib.rs", writes, not, f);
    // In a file of its own the function's file isn't linted for another reason.
    let of = |m| {
        with_macros(&[
            ("a/src/lib.rs", "#[macro_use] mod m;\nmod x;\n"),
            ("a/src/x.rs", "async fn f() {}\npub fn b() { m!(); }\n"),
            ("a/src/m.rs", m),
        ])
    };
    assert_eq!(both_ways(&of(uses), &of(empty)), [["a/src/x.rs:clippy::unused_async"]; 2]);
}

/// A library's macro that keeps what it is given, and didn't, adds a finding in the file of another package that calls it.
#[test]
fn a_library_s_macro_that_changes_adds_a_finding_in_its_callers() {
    let of = |rule: &str| {
        let library = format!("#[macro_export] macro_rules! m {{ ($($t:tt)*) => {{ {rule} }} }}\n");
        with_macros(&[("a/src/lib.rs", "mod x;\n"), ("a/src/x.rs", "ext::m! { pub const A: u8 = 01; }\n"), ("ext/src/lib.rs", &library)])
    };
    assert_eq!(both_ways(&of(""), &of("$($t)*")), [["a/src/x.rs:clippy::zero_prefixed_literal"]; 2]);
    assert_eq!(both_ways(&of("$($t)*"), &of("")), [[""; 0]; 2]);
}

/// Which macros there are to call depends on the manifests too, and on which package has a library.
#[test]
fn a_package_that_changes_reaches_those_that_depend_on_it() {
    let lib = ("a/src/lib.rs", "pub async fn f() {}\npub fn b() { ext::m!(); pm::m!(); }\n");
    let uses = "#[macro_export] macro_rules! m { () => { let _ = crate::f; } }\n";
    let code = [
        ("pm/src/lib.rs", "#[proc_macro] pub fn m(_: T) -> T { code::code() }\n"),
        ("code/src/lib.rs", "pub const C: &str = \"let _ = crate::f;\";\n"),
    ];
    let finding = ["a/src/lib.rs:clippy::unused_async"];
    // What a package that the proc macro depends on says.
    let was = with_macros(&[&[lib], &code[..]].concat());
    let mut now = was.clone();
    now.insert("code/src/lib.rs".into(), "pub const C: &str = \"1\";\n".into());
    assert_eq!(both_ways(&was, &now), [finding; 2]);
    // One that is a proc macro's no more, and one that is named no more.
    let by_inner = with_macros(&[lib, ("inner/src/lib.rs", uses)]);
    for (was, path, from) in [(was, "pm/Cargo.toml", "code.path"), (by_inner, "ext/Cargo.toml", "inner.path")] {
        let mut now = was.clone();
        now.insert(path.into(), was[&PathBuf::from(path)].replace(from, "#"));
        assert_eq!(both_ways(&was, &now), [finding; 2], "{path}");
    }
    // A library that goes, whose macro stays in its other file.
    let was = with_macros(&[lib, ("ext/src/lib.rs", "mod m;\n"), ("ext/src/m.rs", uses)]);
    let mut now = was.clone();
    now.remove(&PathBuf::from("ext/src/lib.rs"));
    assert_eq!(both_ways(&was, &now), [finding; 2]);
}

/// A workspace of the packages `a` and `b` with `files`, and the one that `edits` make of it.
fn two_packages(files: &[(&str, &str)], edits: &[(&str, &str)]) -> [BTreeMap<PathBuf, String>; 2] {
    let manifest = |name: &str| {
        let lints = "[lints.clippy]\nunwrap_used = \"warn\"\ndbg_macro = \"warn\"\n";
        format!("[package]\nname = \"{name}\"\nedition = \"2024\"\nautobins = false\n{lints}")
    };
    let mut base = BTreeMap::from([
        (PathBuf::from("Cargo.toml"), "[workspace]\nmembers = [\"a\", \"b\"]\n".to_string()),
        (PathBuf::from("a/Cargo.toml"), manifest("a")),
        (PathBuf::from("b/Cargo.toml"), manifest("b")),
    ]);
    base.extend(files.iter().map(|(p, t)| (PathBuf::from(p), t.to_string())));
    let mut head = base.clone();
    head.extend(edits.iter().map(|(p, t)| (PathBuf::from(p), t.to_string())));
    [base, head]
}

const OWN_DBG: &str = "#[macro_export]\nmacro_rules! dbg { ($e:expr) => { $e } }\n";

/// #142: `src/bin/x.rs` is no target once nothing names it, and then its `dbg!` isn't the one that `src/q.rs` calls, which didn't change.
#[test]
fn a_macro_of_a_file_that_is_no_target_any_more_adds_the_findings_it_hid() {
    let files =
        [("a/src/lib.rs", "mod m;\nmod q;\n"), ("a/src/m.rs", "loads!(x);\n"), ("a/src/q.rs", BODIES[2]), ("a/src/bin/x.rs", OWN_DBG)];
    let [base, head] = two_packages(&files, &[("a/src/m.rs", "")]);
    let [scoped, full] = both_ways(&base, &head);
    assert_eq!(full, ["a/src/q.rs:clippy::dbg_macro"]);
    assert_eq!(scoped, full);
}

/// #142: the package `b`, which the change doesn't reach, names a file of `a`, so it isn't idle at the head and no module is guessed
/// to load it at the base.
#[test]
fn a_file_that_an_unread_package_names_is_no_other_one_by_a_change() {
    let names = |file: &str| format!("loads!(\"../../a/src/{file}\");\n");
    // It is linted by itself when `a` loads it no more.
    let lib = "#[allow(clippy::unwrap_used)]\n#[path = \"bin/x.rs\"]\nmod x;\n";
    let by_b = names("bin/x.rs");
    let files = [("a/src/lib.rs", "mod m;\n"), ("a/src/m.rs", lib), ("a/src/bin/x.rs", BODIES[0]), ("b/src/lib.rs", &by_b)];
    let [base, head] = two_packages(&files, &[("a/src/m.rs", "")]);
    let [scoped, full] = both_ways(&base, &head);
    assert_eq!(full, ["a/src/bin/x.rs:clippy::unwrap_used"]);
    assert_eq!(scoped, full);
    // The build script stops to name its directory, which without `b` would take the `allow` from it.
    let lib = "#[allow(clippy::unwrap_used)]\nmod made {\n    include!(concat!(env!(\"OUT_DIR\"), \"/m.rs\"));\n}\n";
    for (by_b, added) in [(names("y/x.rs"), &[][..]), (String::new(), &["a/src/y/x.rs:clippy::unwrap_used"])] {
        let files = [("a/src/lib.rs", lib), ("a/build.rs", SCRIPTS[2]), ("a/src/y/x.rs", BODIES[0]), ("b/src/lib.rs", &by_b)];
        let [base, head] = two_packages(&files, &[("a/build.rs", SCRIPTS[0])]);
        let [scoped, full] = both_ways(&base, &head);
        assert_eq!(full, added, "{by_b}");
        assert_eq!(scoped, full, "{by_b}");
    }
}

/// #142: only `b` names the file with `a`'s own `dbg!`, which the changed file calls, or with a macro that may be the one that the
/// changed file calls by the name that it gives to std's.
#[test]
fn a_macro_of_a_file_that_an_unread_package_names_counts() {
    let renamed = "use std::dbg as d;\npub fn h(v: u8) -> u8 { d!(v) }\n";
    for (own, calls) in [(OWN_DBG, BODIES[2]), ("macro_rules! d { ($e:expr) => { $e } }\n", renamed)] {
        for (by_b, added) in [("loads!(\"../../a/src/bin/x.rs\");\n", &[][..]), ("", &["a/src/q.rs:clippy::dbg_macro"])] {
            let files = [("a/src/lib.rs", "mod q;\n"), ("a/src/q.rs", ""), ("a/src/bin/x.rs", own), ("b/src/lib.rs", by_b)];
            let [base, head] = two_packages(&files, &[("a/src/q.rs", calls)]);
            let [scoped, full] = both_ways(&base, &head);
            assert_eq!(full, added, "{own}{by_b}");
            assert_eq!(scoped, full, "{own}{by_b}");
        }
    }
}

/// The same for a call in a file that is linted only because another file with such a macro goes: `src/m/j.rs`, to a test's crate.
#[test]
fn a_macro_of_a_file_that_an_unread_package_names_counts_in_a_file_that_the_change_reaches_by_another() {
    for (by_b, added) in [("loads!(\"../../a/src/bin/x.rs\");\n", &[][..]), ("", &["a/src/q.rs:clippy::dbg_macro"])] {
        let files = [
            ("a/src/lib.rs", "mod m;\nmod q;\n"),
            ("a/src/m/mod.rs", "mod j;\n"),
            ("a/src/m/j.rs", OWN_DBG),
            ("a/src/q.rs", BODIES[2]),
            ("a/src/bin/x.rs", OWN_DBG),
            ("a/tests/it.rs", "#[path = \"../src/m/j.rs\"]\nmod j;\n"),
            ("b/src/lib.rs", by_b),
        ];
        let [base, head] = two_packages(&files, &[("a/src/m/mod.rs", "")]);
        let [scoped, full] = both_ways(&base, &head);
        assert_eq!(full, added, "{by_b}");
        assert_eq!(scoped, full, "{by_b}");
    }
}

/// `src/bin/x.rs` is no target, and `b` isn't read for its macro where no call may be of it. Only a run that reads `b` says that its
/// `mod` has no file.
#[test]
fn a_macro_that_no_linted_file_may_call_reads_no_other_package() {
    let renamed = "use std::dbg as d;\npub fn h(v: u8) -> u8 { d!(v) }\n";
    let own = "macro_rules! own { () => {} }\n";
    for (macros, now, read) in [(own, BODIES[2], false), (OWN_DBG, BODIES[0], false), (OWN_DBG, BODIES[2], true), (own, renamed, true)] {
        let files = [("a/src/lib.rs", "mod q;\n"), ("a/src/q.rs", ""), ("a/src/bin/x.rs", macros), ("b/src/lib.rs", "mod gone;\n")];
        let [base, head] = two_packages(&files, &[("a/src/q.rs", now)]);
        let unchecked = change_of(&Config::with_every_preview(), &base, &head).unchecked;
        assert_eq!(unchecked.iter().any(|(path, _)| path == "b/src/lib.rs"), read, "{macros}{now}: {unchecked:?}");
    }
}

/// The first `macro_rules!` of a package matters to a file that gives another name to a macro of std's, and to no other.
#[test]
fn another_file_s_first_macro_reaches_the_files_that_rename_one_of_std_s() {
    let renamed = "use std::dbg as d;\npub fn h(v: u8) -> u8 { d!(v) }\n";
    let files = [
        ("a/src/lib.rs", "mod m;\nmod q;\nmod r;\n"),
        ("a/src/m/mod.rs", "macro_rules! d { () => {} }\n"),
        ("a/src/q.rs", BODIES[2]),
        ("a/src/r.rs", renamed),
    ];
    let [base, head] = two_packages(&files, &[("a/src/m/mod.rs", "")]);
    let [scoped, full] = both_ways(&base, &head);
    assert_eq!(full, ["a/src/r.rs:clippy::dbg_macro"]);
    assert_eq!(scoped, full);
    assert_eq!(change_of(&Config::with_every_preview(), &base, &head).head_files, 2, "src/m/mod.rs and src/r.rs");
}

/// An idle file's `#[macro_use]` hands on the macros of the files that no crate has, such as `src/old.rs`, when something names it.
#[test]
fn a_macro_use_in_a_file_that_an_unread_package_names_counts() {
    let own_dbg = "macro_rules! dbg { ($e:expr) => { $e } }\n";
    let with_rules = format!("{HANDS_ON}macro_rules! own {{ () => {{}} }}\n");
    let finding = &["a/src/q.rs:clippy::dbg_macro"][..];
    // The change calls `dbg!`, or takes the macro of that name away from a call that stays.
    let (called, taken) = (("a/src/q.rs", BODIES[2]), ("a/src/old.rs", ""));
    for (idle, change, by_b, added) in [
        (with_rules.as_str(), called, true, &[][..]),
        (HANDS_ON, called, true, &[]),
        (HANDS_ON, called, false, finding),
        (HANDS_ON, taken, true, finding),
        (HANDS_ON, taken, false, &[]),
    ] {
        let q = if change == taken { BODIES[2] } else { "" };
        let by_b = if by_b { "loads!(\"../../a/src/bin/x.rs\");\n" } else { "" };
        let files =
            [("a/src/lib.rs", "mod q;\n"), ("a/src/q.rs", q), ("a/src/old.rs", own_dbg), ("a/src/bin/x.rs", idle), ("b/src/lib.rs", by_b)];
        let [base, head] = two_packages(&files, &[change]);
        let [scoped, full] = both_ways(&base, &head);
        assert_eq!(full, added, "{idle}{change:?}{by_b}");
        assert_eq!(scoped, full, "{idle}{change:?}{by_b}");
    }
}

/// The same for a call in another idle file, when the change takes away the `#[macro_use]` that hands on what an idle file has.
#[test]
fn a_macro_use_that_goes_counts_for_files_that_an_unread_package_names() {
    let own_dbg = "macro_rules! dbg { ($e:expr) => { $e } }\n";
    let by_b = "loads!(\"../../a/src/bin/x.rs\");\nloads!(\"../../a/src/bin/y.rs\");\n";
    for (by_b, added) in [(by_b, &["a/src/bin/y.rs:clippy::dbg_macro"][..]), ("", &[])] {
        let files = [
            ("a/src/lib.rs", ""),
            ("a/src/old.rs", HANDS_ON),
            ("a/src/bin/x.rs", own_dbg),
            ("a/src/bin/y.rs", BODIES[2]),
            ("b/src/lib.rs", by_b),
        ];
        let [base, head] = two_packages(&files, &[("a/src/old.rs", "")]);
        let [scoped, full] = both_ways(&base, &head);
        assert_eq!(full, added, "{by_b}");
        assert_eq!(scoped, full, "{by_b}");
    }
}

/// A build script that isn't named `build.rs` may set a tool's name too: one alone, one of several, and one outside of the package.
#[test]
fn a_build_script_of_another_name_that_sets_a_name_adds_the_findings_under_it() {
    for (build, path) in [
        ("\"build.rs\"", "a/build.rs"),
        ("\"b/s.rs\"", "a/b/s.rs"),
        ("[\"build.rs\", \"b/s.rs\"]", "a/b/s.rs"),
        ("\"../shared/s.rs\"", "shared/s.rs"),
    ] {
        let manifest = format!("[package]\nname = \"a\"\nbuild = {build}\n");
        let files = [("a/Cargo.toml", manifest.as_str()), ("a/src/lib.rs", OLD), ("a/build.rs", SCRIPTS[0]), (path, SCRIPTS[0])];
        let [base, head] = two_packages(&files, &[(path, SCRIPTS[4])]);
        let [scoped, full] = both_ways(&base, &head);
        assert_eq!(full, ["a/src/lib.rs:clippy::deprecated_semver"], "{build}");
        assert_eq!(scoped, full, "{build}");
    }
}

/// #74: the `#![..]`s of a module's file set levels for the attributes on its `mod` too, so the file that has that is reached, wherever it is.
#[test]
fn the_levels_in_a_module_s_file_reach_the_file_of_its_mod() {
    let allow = "#![allow(clippy::allow_attributes)]\n";
    for (lib, path) in [
        ("#[allow(dead_code)]\nmod a;\n", "src/a.rs"),
        ("#[allow(dead_code)]\nmod a;\n", "src/a/mod.rs"),
        ("mod m {\n    #[allow(dead_code)]\n    mod a;\n}\n", "src/m/a.rs"),
        ("#[allow(dead_code)]\n#[path = \"x/y/b.rs\"]\nmod a;\n", "src/x/y/b.rs"),
    ] {
        let of = |text: &str| -> BTreeMap<PathBuf, String> {
            let manifest = "[package]\nname = \"a\"\nedition = \"2024\"\n[lints.clippy]\nallow_attributes = \"warn\"\n";
            [("Cargo.toml", manifest), ("src/lib.rs", lib), (path, text)].map(|(p, t)| (PathBuf::from(p), t.to_string())).into()
        };
        assert_eq!(both_ways(&of(allow), &of("")), [["src/lib.rs:clippy::allow_attributes"]; 2], "{path}");
        assert_eq!(both_ways(&of(""), &of(allow)), [[""; 0]; 2], "{path}, back");
    }
}

/// A macro of another file that writes something else adds a finding in its own file, or in the one that calls it, which didn't change.
#[test]
fn a_macro_of_another_file_that_changes_adds_the_findings_of_its_calls() {
    let package = "[package]\nname = \"p\"\nedition = \"2024\"\n";
    let macros = |rules: &str| format!("macro_rules! m {{ {rules} }}\n");
    let of = |rules: &str, calls: &str| -> BTreeMap<PathBuf, String> {
        let lib = "#[macro_use]\nmod macros;\nmod calls;\nmod quiet;\n".to_string();
        let files = [
            ("Cargo.toml", package.to_string()),
            ("src/lib.rs", lib),
            ("src/macros.rs", macros(rules)),
            ("src/calls.rs", calls.to_string()),
            ("src/quiet.rs", "#![allow(clippy::zero_prefixed_literal)]\nm!();\n".to_string()),
        ];
        files.into_iter().map(|(path, text)| (PathBuf::from(path), text)).collect()
    };
    let (clean, writes, drops) =
        ("($($t:tt)*) => { $($t)* };", "($($t:tt)*) => { const A: u8 = 01; $($t)* };", "($($t:tt)*) => { const A: u8 = 1; };");
    let call = "m!(fn f(a: u8) -> u8 { return a; });\n";
    let none: [&str; 0] = [];
    for (was, now, added) in [
        ((clean, "m!();\n"), (writes, "m!();\n"), &["src/macros.rs:clippy::zero_prefixed_literal"][..]),
        ((drops, call), (clean, call), &["src/calls.rs:clippy::needless_return"]),
        ((writes, ""), (writes, call), &["src/calls.rs:clippy::needless_return", "src/macros.rs:clippy::zero_prefixed_literal"]),
        // It had that finding by a call that is gone, or has it by one that didn't change.
        ((writes, call), (writes, ""), &none),
        ((writes, "m!();\n"), (writes, "m!();\nm!();\n"), &none),
    ] {
        let [scoped, full] = both_ways(&of(was.0, was.1), &of(now.0, now.1));
        assert_eq!(scoped, full, "{was:?} {now:?}");
        assert_eq!(full, added, "{was:?} {now:?}");
    }
}

/// #291: the file of a `mod` decides whether a call after it is still of the definition before it, in a file that doesn't change.
#[test]
fn a_module_that_no_longer_hands_on_a_macro_adds_the_findings_of_the_calls_after_it() {
    let of = |hands: &str| -> BTreeMap<PathBuf, String> {
        let lib = "macro_rules! m { () => { pub const A: u8 = 01; }; }\nmod b;\nm!();\n";
        let files = [
            ("Cargo.toml", "[package]\nname = \"p\"\nedition = \"2024\"\n".to_string()),
            ("src/lib.rs", lib.to_string()),
            ("src/b.rs", format!("{hands}macro_rules! m {{ () => {{ pub const A: u8 = 2; }}; }}\n")),
        ];
        files.into_iter().map(|(path, text)| (PathBuf::from(path), text)).collect()
    };
    let hands = "#![macro_use]\n";
    for (was, now, added) in [(hands, "", &["src/lib.rs:clippy::zero_prefixed_literal"][..]), ("", hands, &[])] {
        let [scoped, full] = both_ways(&of(was), &of(now));
        assert_eq!(scoped, full, "{was:?} {now:?}");
        let literals: Vec<&String> = full.iter().filter(|found| found.ends_with("zero_prefixed_literal")).collect();
        assert_eq!(literals, added, "{was:?} {now:?}");
    }
}

/// A macro that writes a `mod` decides what the module's file inherits, which neither that file nor the one with the call shows.
#[test]
fn a_macro_that_hands_down_something_else_adds_the_findings_of_the_modules_it_writes() {
    let of = |hands: &str, call: &str| -> BTreeMap<PathBuf, String> {
        let files = [
            ("Cargo.toml", "[package]\nname = \"p\"\nedition = \"2024\"\n".to_string()),
            ("src/lib.rs", "#[macro_use]\nmod macros;\nmod calls;\n".to_string()),
            ("src/macros.rs", format!("macro_rules! hand {{ ($($n:ident)*) => {{ $({hands} mod $n;)* }}; }}\n")),
            ("src/calls.rs", call.to_string()),
            ("src/calls/a.rs", "mod b;\nconst A: u8 = 01;\n".to_string()),
            ("src/calls/a/b.rs", "const B: u8 = 02;\n".to_string()),
        ];
        files.into_iter().map(|(path, text)| (PathBuf::from(path), text)).collect()
    };
    let (allows, call) = ("#[allow(clippy::zero_prefixed_literal)]", "hand!(a);\n");
    let both = ["src/calls/a.rs:clippy::zero_prefixed_literal", "src/calls/a/b.rs:clippy::zero_prefixed_literal"];
    for (was, now, added) in [
        ((allows, call), ("", call), &both[..]),
        (("", call), (allows, call), &[]),
        // The call is by another name, of a plain `mod` or of none.
        ((allows, call), (allows, "mod a;\n"), &both),
        (("", "mod a;\n"), ("", call), &[]),
    ] {
        let [scoped, full] = both_ways(&of(was.0, was.1), &of(now.0, now.1));
        assert_eq!(scoped, full, "{was:?} {now:?}");
        // Others hang on what the crate has now, such as `dead_code`.
        let literals: Vec<&String> = full.iter().filter(|found| found.ends_with("zero_prefixed_literal")).collect();
        assert_eq!(literals, added, "{was:?} {now:?}");
    }
}
