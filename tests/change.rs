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
    // What loads a file that may be no target.
    "pub fn i() { include!(\"bin/tool.rs\"); }\n",
    "modules!(other common);\n",
    // What loads, or may load, a file that a build script's module is guessed to load.
    "pub mod n { include!(\"made/c.rs\"); }\n",
    "modules!(c);\n",
    "id! { mod z { include!(concat!(env!(\"OUT_DIR\"), \"/m.rs\")); } }\n",
    "include!(env!(\"LIST\"));\n",
];

const HEADS: &[&str] = &[
    "",
    "",
    "#![allow(clippy::unwrap_used)]\n",
    "#![warn(clippy::todo)]\n",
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
];

const ROOTS: &[&str] = &[
    "[workspace]\nmembers = [\"a\", \"b\"]\n[workspace.lints.clippy]\nunwrap_used = \"warn\"\ntodo = \"warn\"\n",
    "[workspace]\nmembers = [\"a\", \"b\"]\n[workspace.lints.clippy]\nunwrap_used = \"warn\"\ntodo = \"deny\"\n",
    "[workspace]\nmembers = [\"a\", \"b\"]\n",
];

const PACKAGES: &[&str] = &[
    "[package]\nname = \"p\"\n[lints]\nworkspace = true\n",
    "[package]\nname = \"p\"\n[lints.clippy]\nunwrap_used = \"allow\"\ntodo = \"warn\"\n",
    "[package]\nname = \"p\"\n",
    "[package]\nname = \"p\"\n[features]\ndefault = [\"on\"]\non = []\noff = []\n[lints]\nworkspace = true\n",
    "[package]\nname = \"p\"\n[features]\non = []\noff = []\n[lints]\nworkspace = true\n[[test]]\nname = \"it\"\nrequired-features = [\"on\"]\n",
    "[package]\nname = \"p\"\nedition = \"2024\"\nautobins = false\nautotests = false\n[lints]\nworkspace = true\n",
    "[package]\nname = \"p\"\n[lints]\nworkspace = true\n[[bin]]\nname = \"x\"\n",
    "[package]\nname = \"q\"\n[dev-dependencies]\np = { path = \"../a\", features = [\"off\", \"on\"] }\n",
];

const CLIPPY: &[&str] = &["allow-unwrap-in-tests = true\n", "too-many-arguments-threshold = 10\n"];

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
    if rng.chance(30) {
        files.insert(PathBuf::from("a/clippy.toml"), rng.pick(CLIPPY).to_string());
    }
    for path in RS {
        if rng.chance(70) {
            files.insert(PathBuf::from(path), rust(rng));
        }
    }
    if rng.chance(60) {
        files.insert(PathBuf::from("a/build.rs"), rng.pick(SCRIPTS).to_string());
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
                if rng.chance(30) {
                    head.remove(&PathBuf::from("a/build.rs"));
                } else {
                    head.insert(PathBuf::from("a/build.rs"), rng.pick(SCRIPTS).to_string());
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

fn sorted(mut added: Vec<Added>) -> Vec<(String, u32, u32, String, String, usize, usize)> {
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

/// What `lint_change` and the two full runs say that a change adds, each as `file:lint`: a workspace of the packages `a` and `b`
/// with `files`, of which `edits` are other ones at the head.
fn scoped_and_full(files: &[(&str, &str)], edits: &[(&str, &str)]) -> [Vec<String>; 2] {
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
    let changed: Vec<PathBuf> = edits.iter().map(|(p, _)| PathBuf::from(p)).collect();
    let config = Config::with_every_preview();
    let full = |files| lint_located(&memory(files), &config, &mut Cache::default(), 1);
    let shown = |added: Vec<Added>| sorted(added).into_iter().map(|(path, _, _, lint, ..)| format!("{path}:{lint}")).collect();
    let scoped = lint_change(&memory(&base), &memory(&head), &changed, &config, &mut Cache::default(), 1);
    [shown(scoped.added), shown(subtract(&full(&base), &full(&head)))]
}

const OWN_DBG: &str = "#[macro_export]\nmacro_rules! dbg { ($e:expr) => { $e } }\n";

/// #142: `src/bin/x.rs` is no target once nothing names it, and then its `dbg!` isn't the one that `src/q.rs` calls, which didn't change.
#[test]
fn a_macro_of_a_file_that_is_no_target_any_more_adds_the_findings_it_hid() {
    let files =
        [("a/src/lib.rs", "mod m;\nmod q;\n"), ("a/src/m.rs", "loads!(x);\n"), ("a/src/q.rs", BODIES[2]), ("a/src/bin/x.rs", OWN_DBG)];
    let [scoped, full] = scoped_and_full(&files, &[("a/src/m.rs", "")]);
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
    let [scoped, full] = scoped_and_full(&files, &[("a/src/m.rs", "")]);
    assert_eq!(full, ["a/src/bin/x.rs:clippy::unwrap_used"]);
    assert_eq!(scoped, full);
    // The build script stops to name its directory, which without `b` would take the `allow` from it.
    let lib = "#[allow(clippy::unwrap_used)]\nmod made {\n    include!(concat!(env!(\"OUT_DIR\"), \"/m.rs\"));\n}\n";
    for (by_b, added) in [(names("y/x.rs"), &[][..]), (String::new(), &["a/src/y/x.rs:clippy::unwrap_used"])] {
        let files = [("a/src/lib.rs", lib), ("a/build.rs", SCRIPTS[2]), ("a/src/y/x.rs", BODIES[0]), ("b/src/lib.rs", &by_b)];
        let [scoped, full] = scoped_and_full(&files, &[("a/build.rs", SCRIPTS[0])]);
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
            let [scoped, full] = scoped_and_full(&files, &[("a/src/q.rs", calls)]);
            assert_eq!(full, added, "{own}{by_b}");
            assert_eq!(scoped, full, "{own}{by_b}");
        }
    }
}
