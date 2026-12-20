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
        match rng.below(12) {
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

#[test]
fn a_change_adds_exactly_what_the_full_runs_differ_by() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let config = Config::default();
    for case in 0..400 {
        let before = workspace(&mut rng);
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
        let full =
            subtract(&lint_located(&base, &config, &mut Cache::default(), 1), &lint_located(&head, &config, &mut Cache::default(), 1));
        let mut cache = Cache::default();
        let scoped = lint_change(&base, &head, &changed, &config, &mut cache, 2);
        assert_eq!(sorted(scoped.added), sorted(full), "case {case}: changed {changed:?}\nbase {before:#?}\nhead {after:#?}");
        // A second run answers from the cache and agrees.
        let again = lint_change(&base, &head, &changed, &config, &mut cache, 2);
        assert_eq!(again.hits, again.base_files + again.head_files, "case {case}");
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
    let change = lint_change(&memory(&base), &memory(&head), &[PathBuf::from("src/m.rs")], &Config::default(), &mut Cache::default(), 1);
    let got: Vec<_> = change.added.iter().map(|a| (a.at.item.as_str(), a.at.finding.line)).collect();
    assert_eq!(got, [("n", 4)]);
    assert_eq!((change.base_files, change.head_files), (1, 1), "src/lib.rs is read for the module tree, not linted");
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
    let change = lint_change(&memory(&base), &memory(&head), &[PathBuf::from("src/x.rs")], &Config::default(), &mut Cache::default(), 1);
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
    let change = lint_change(&memory(&base), &memory(&head), &[PathBuf::from("src/x.rs")], &Config::default(), &mut Cache::default(), 1);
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
    let change =
        lint_change(&memory(&base), &memory(&head), &[PathBuf::from("src/imp/unix.rs")], &Config::default(), &mut Cache::default(), 1);
    let got: Vec<_> = change.added.iter().map(|a| (a.at.path.as_str(), a.at.item.as_str())).collect();
    assert_eq!(got, [("src/imp/helpers.rs", "g")]);
}
