//! The files that a crate may have and its walk ([`crate::krate`]) doesn't load, because a macro writes their `mod`:
//! `cfg_rt! { pub mod runtime; }`, `modules!(a b)` with a `mod $name;` in it, a proc macro that lists a directory.
//!
//! What a macro writes isn't known, so this goes by the files: one beside the crate's that no crate loads may be one of
//! its modules, and so may one that another crate loads when a word of the macros is its name. A lint that asks whether any code
//! of the crate does something reads these too, and says nothing where they can't be told.

use crate::files::Files;
use crate::krate::Crate;
use crate::outline::{Item, may_give_a_path};
use crate::texts::Texts;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// What is in a directory: found once for all the crates that have files there, such as a package's tests.
pub(crate) struct Beside {
    pub(crate) dir: PathBuf,
    /// The files that no crate loads.
    pub(crate) free: Vec<PathBuf>,
    /// The files that some crate loads.
    taken: Vec<PathBuf>,
    /// A module's file may be in it that isn't listed, or one of `free` may load one from anywhere.
    unknown: bool,
}

/// The files that the macros of a crate may load.
#[derive(Default)]
pub(crate) struct Hidden {
    /// Those that no crate loads.
    pub(crate) beside: Vec<Arc<Beside>>,
    /// Those that another crate loads too.
    pub(crate) named: BTreeSet<PathBuf>,
}

impl Hidden {
    pub(crate) fn files(&self) -> impl Iterator<Item = &Path> {
        self.beside.iter().flat_map(|b| &b.free).chain(&self.named).map(PathBuf::as_path)
    }
}

/// The files of a tree, by whether a crate loads them.
pub(crate) struct Tree<'a> {
    files: &'a dyn Files,
    texts: &'a Texts<'a>,
    /// Finds the files that some crate loads.
    load: &'a (dyn Fn() -> HashSet<PathBuf> + Sync),
    loaded: OnceLock<HashSet<PathBuf>>,
    dirs: Mutex<HashMap<PathBuf, Arc<OnceLock<Arc<Beside>>>>>,
}

impl<'a> Tree<'a> {
    pub(crate) fn new(files: &'a dyn Files, texts: &'a Texts<'a>, load: &'a (dyn Fn() -> HashSet<PathBuf> + Sync)) -> Tree<'a> {
        Tree { files, texts, load, loaded: OnceLock::new(), dirs: Mutex::default() }
    }

    pub(crate) fn root(&self) -> &Path {
        self.files.root()
    }

    fn beside(&self, dir: &Path) -> Arc<Beside> {
        let of_dir = self.dirs.lock().unwrap_or_else(PoisonError::into_inner).entry(dir.to_path_buf()).or_default().clone();
        of_dir.get_or_init(|| Arc::new(self.look(dir))).clone()
    }

    fn look(&self, dir: &Path) -> Beside {
        let loaded = self.loaded.get_or_init(self.load);
        // The paths are sorted, so those in a directory are together.
        let from = self.files.paths().partition_point(|p| p.as_path() < dir);
        let below = self.files.paths()[from..].iter().take_while(|p| p.starts_with(dir));
        let (taken, free): (Vec<_>, Vec<_>) =
            below.filter(|p| p.extension().is_some_and(|e| e == "rs")).cloned().partition(|p| loaded.contains(p));
        let unknown = self.files.omits(dir) || free.iter().any(|p| self.may_load_any(p));
        Beside { dir: dir.to_path_buf(), free, taken, unknown }
    }

    /// Whether the file `path` may load one from anywhere, as it names its modules' files itself, or can't be read.
    fn may_load_any(&self, path: &Path) -> bool {
        self.texts.read(path).is_none_or(|text| may_give_a_path(&text))
    }

    /// The files that the macros of `krate` may load, or `None` when they may be anywhere: a macro has an `include!`, a
    /// `path = ..` or the `mod` of a file that isn't there, or the tree has directories that it doesn't list. `tests` says whether
    /// code that only tests have counts.
    pub(crate) fn hidden(&self, krate: &Crate<'_>, tests: bool) -> Option<Hidden> {
        let files = self.files;
        let mut words: HashSet<&str> = HashSet::new();
        let (mut called, mut anywhere, mut writes) = (false, false, false);
        let modules = || krate.modules.iter().filter(|m| tests || !m.attrs.test);
        for m in modules() {
            for item in m.items {
                match item {
                    Item::Macro { words: all, mods, paths, .. } => {
                        called = true;
                        let there =
                            |name: &String| files.has(&m.dir.join(format!("{name}.rs"))) || files.has(&m.dir.join(name).join("mod.rs"));
                        anywhere |= *paths || all.iter().any(|w| w == "include") || !mods.iter().all(there);
                        words.extend(all.iter().map(String::as_str));
                    }
                    Item::MacroDef { in_use, mods, paths, handed, .. } => {
                        anywhere |= paths;
                        writes |= mods;
                        words.extend(in_use.iter().chain(handed).map(String::as_str));
                    }
                    _ => {}
                }
            }
        }
        // With a `path`, one that is called in a body may load a file too.
        if anywhere {
            return None;
        }
        // Without one it can't: rustc refuses the `mod name;` of a file in a body.
        if !called {
            return Some(Hidden::default());
        }
        let own: HashSet<&Path> = modules().map(|m| m.file).collect();
        // An inline module with a `#[path]` has its files in a directory that none of the crate's may be in.
        let dirs: BTreeSet<&Path> = own.iter().filter_map(|f| f.parent()).chain(modules().map(|m| m.dir.as_path())).collect();
        let climbs = |dir: &Path| dir.strip_prefix(files.root()).map_or(true, |d| d.components().any(|c| c == Component::ParentDir));
        if dirs.iter().any(|dir| climbs(dir)) {
            return None;
        }
        let mut hidden = Hidden::default();
        for dir in dirs.iter().filter(|d| !d.ancestors().skip(1).any(|a| dirs.contains(a))) {
            let beside = self.beside(dir);
            if beside.unknown {
                return None;
            }
            // A word of a macro names the module, or one that it is in.
            let is_named = |path: &Path| {
                let inside = path.strip_prefix(dir).unwrap_or(path);
                inside.ancestors().any(|p| p.file_stem().and_then(OsStr::to_str).is_some_and(|n| words.contains(n)))
            };
            let named = beside.taken.iter().filter(|p| !own.contains(p.as_path()) && is_named(p));
            hidden.named.extend(named.cloned());
            hidden.beside.push(beside);
        }
        if hidden.named.iter().any(|p| self.may_load_any(p)) {
            return None;
        }
        // A `mod $name;` of a file that isn't here.
        (!writes || hidden.files().next().is_some()).then_some(hidden)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crate_lints::tests::{found, found_with_links};
    use crate::texts::Wanted;
    use crate::{Lint, Memory};

    const LEVEL: &str = "#![warn(clippy::unused_async)]\n";
    const CFG_RT: &str = "macro_rules! cfg_rt { ($($i:item)*) => { $($i)* } }\n";
    const MODS: &str = "macro_rules! mods { ($($n:ident)*) => { $(mod $n;)* } }\n";
    const USES: &str = "pub fn h() { let _ = crate::f; }\n";

    /// The findings of `unused_async` in a package whose library has `head`, an `async fn f` and the other `files`.
    fn unused(head: &str, files: &[(&str, &str)], links: &[(&str, &str)]) -> Vec<String> {
        let lib = format!("{LEVEL}{head}\npub async fn f() {{}}\n");
        found_with_links(&[&[("src/lib.rs", lib.as_str())], files].concat(), links, Lint::UnusedAsync)
    }

    // What clippy says in each of these is from real clippy 1.100.1 (2026-12-22).

    #[test]
    fn a_module_in_a_directory_that_a_listing_leaves_out_may_name_anything() {
        let cfg = |module: &str| format!("{CFG_RT}cfg_rt! {{ mod {module}; }}");
        let mods = format!("{MODS}mods!(a target);");
        let cases: [(&str, &[(&str, &str)]); 7] = [
            (&cfg("target"), &[("src/target/mod.rs", USES)]),
            (&cfg("node_modules"), &[("src/node_modules/mod.rs", USES)]),
            (&cfg("vendor"), &[("src/vendor.rs", "mod x;\n"), ("src/vendor/x.rs", USES)]),
            (&mods, &[("src/a.rs", ""), ("src/target/mod.rs", USES)]),
            ("other::mod_target!();", &[("src/target/mod.rs", USES)]),
            ("other::mod_target_inline!();", &[("src/target/x.rs", USES)]),
            (&cfg("a"), &[("src/a.rs", "mod target;\n"), ("src/a/target/mod.rs", USES)]),
        ];
        for (head, files) in cases {
            assert_eq!(unused(head, files, &[]), [""; 0], "{head}");
        }
        // Outside the crate's own directories they are nobody's modules.
        assert_eq!(unused(&cfg("a"), &[("src/a.rs", ""), ("vendor/d/src/lib.rs", USES)], &[]).len(), 1);
    }

    #[test]
    fn what_cargo_keeps_beside_a_manifest_is_a_module_only_with_a_file_of_its_own() {
        let manifest = ("Cargo.toml", "[package]\nname = \"a\"\nedition = \"2024\"\n[lib]\npath = \"lib.rs\"\n");
        let lib = format!("{LEVEL}{MODS}mods!(a vendor);\npub async fn f() {{}}\n");
        let of = |files: &[(&str, &str)]| found(&[&[manifest, ("lib.rs", lib.as_str()), ("a.rs", "")], files].concat(), Lint::UnusedAsync);
        assert_eq!(of(&[("vendor/mod.rs", USES)]), [""; 0]);
        assert_eq!(of(&[("vendor.rs", "mod x;\n"), ("vendor/x.rs", USES)]), [""; 0]);
        assert_eq!(of(&[("vendor/d/src/lib.rs", USES), ("target/debug/build/o.rs", USES)]), ["lib.rs:4"]);
    }

    #[test]
    fn a_module_behind_a_link_may_name_anything() {
        let mods = format!("{MODS}mods!(a rt);");
        let there = [("src/a.rs", ""), ("shared/rt/mod.rs", USES)];
        assert_eq!(unused(&mods, &there, &[("src/rt", "../shared/rt")]), [""; 0]);
        assert_eq!(unused("other::all!();", &there, &[("src/rt", "../shared/rt")]), [""; 0]);
        // A link out of the tree: what is there can't be read.
        assert_eq!(unused(&mods, &[("src/a.rs", "")], &[("src/rt", "../../rt")]), [""; 0]);
        let deep = [("src/a.rs", "mod rt;\n"), ("shared/rt/mod.rs", USES)];
        assert_eq!(unused(&format!("{MODS}mods!(a);"), &deep, &[("src/a/rt", "../../shared/rt")]), [""; 0]);
        // A linked file is read, and a linked directory without a Rust file is none of the crate's.
        let file = |text| unused(&mods, &[("src/a.rs", ""), ("shared/rt.rs", text)], &[("src/rt.rs", "../shared/rt.rs")]).len();
        assert_eq!((file(USES), file("")), (0, 1));
        assert_eq!(unused(&mods, &[("src/a.rs", ""), ("docs/a.md", "")], &[("src/docs", "../docs")]).len(), 1);
    }

    #[test]
    fn a_module_with_a_path_in_a_body_may_be_anywhere() {
        // rustc refuses a `mod a;` in a body, and takes one that has a `#[path]`.
        let bodies = [
            "macro_rules! m { () => { #[path = \"rt.rs\"] mod a; } }\npub fn b() { m!(); }",
            "pub fn b() { #[path = \"rt.rs\"] mod a; }",
            "pub fn b() { #[path = \"d\"] mod a { mod c; } }",
            "pub fn b() { #[r#path = \"rt.rs\"] mod a; }",
            "pub fn b() { #[cfg_attr(unix, path = \"rt.rs\")] mod a; }",
            "const _: () = { #[path = \"rt.rs\"] mod a; };",
            "pub struct S;\nimpl S { pub fn b() { #[path = \"rt.rs\"] mod a; } }",
            "pub fn b() { other::cfg_rt! { #[path = \"rt.rs\"] mod a; } }",
            "macro_rules! m { ($a:meta, $n:ident) => { #[$a] mod $n; } }\npub fn b() { m!(path = \"rt.rs\", a); }",
        ];
        for body in bodies {
            assert_eq!(unused(body, &[("src/rt.rs", USES), ("src/d/c.rs", USES)], &[]), [""; 0], "{body}");
        }
        for body in [
            "pub fn b() { info!(a, path = \"x\"); let path = \"x.rs\"; }",
            "#[serde(path = \"x.rs\")]\npub fn b() {}",
            "pub fn b() { #[a(path = \"x.rs\")] fn c() {} }",
        ] {
            assert_eq!(unused(body, &[], &[]).len(), 1, "{body}");
        }
        // With an `unsafe` in the file, the walk follows the `mod`s in bodies.
        let walked = "/// # Safety\n/// a\npub unsafe fn b() { #[path = \"rt.rs\"] mod a; }";
        assert_eq!((unused(walked, &[("src/rt.rs", USES)], &[]).len(), unused(walked, &[("src/rt.rs", "")], &[]).len()), (0, 1));
    }

    /// To look each one up by its place takes the square of their number: minutes, where nextest gives a test 30 seconds.
    #[test]
    fn a_body_with_very_many_paths_is_walked_once() {
        let body = format!("pub fn b() {{ log!({}1); }}", "path = \"a\", ".repeat(50_000));
        assert_eq!(unused(&body, &[], &[]).len(), 1);
    }

    #[test]
    fn a_hidden_file_that_gives_a_path_may_load_one_from_anywhere() {
        let head = format!("{CFG_RT}cfg_rt! {{ mod a; }}");
        let of = |a: &str| unused(&head, &[("src/a.rs", a), ("o/rt.rs", USES)], &[]).len();
        assert_eq!(of("#[path = \"../o/rt.rs\"]\nmod rt;\n"), 0);
        assert_eq!(of("other::m!(path = \"../o/rt.rs\", rt);\n"), 0);
        assert_eq!(of("pub fn a() {}\n"), 1);
    }

    #[test]
    fn a_macro_in_a_module_whose_directory_is_elsewhere_loads_from_there() {
        let of = |inside: &str| {
            let head = format!("{MODS}#[path = \"../gen\"]\nmod a {{ {inside} }}");
            unused(&head, &[("gen/rt.rs", USES), ("src/z.rs", "")], &[]).len()
        };
        assert_eq!((of("mods!(rt);"), of("other::all!();"), of("fn g() {}")), (0, 0, 1));
        // `../..` is out of the tree.
        assert_eq!(unused("#[path = \"../../gen\"]\nmod a { other::all!(); }", &[("src/z.rs", "")], &[]), [""; 0]);
    }

    #[test]
    fn a_name_that_a_macro_hands_to_another_is_a_module_s_even_when_another_crate_loads_it() {
        let main = ("src/main.rs", "mod rt;\nfn main() {}\n");
        for inner in ["mods", "other::mods"] {
            let head = format!("{MODS}macro_rules! all {{ () => {{ {inner}!(rt a); }} }}\nall!();");
            assert_eq!(unused(&head, &[main, ("src/rt.rs", USES), ("src/a.rs", "")], &[]), [""; 0], "{inner}");
        }
        // What makes a `#[path]` of a word that its call gives may load a file from anywhere.
        let head = "macro_rules! m { ($k:ident $p:literal $n:ident) => { #[$k = $p] mod $n; } }\nm!(path \"../o/rt.rs\" a);";
        assert_eq!(unused(head, &[("o/rt.rs", USES), ("src/a.rs", "")], &[]), [""; 0]);
        // The program's own module, which no macro names.
        let head = format!("{MODS}macro_rules! all {{ () => {{ mods!(a); println!(\"rt\"); }} }}\nall!();");
        assert_eq!(unused(&head, &[main, ("src/rt.rs", USES), ("src/a.rs", "")], &[]).len(), 1);
    }

    #[test]
    fn a_name_in_the_path_of_the_tree_is_no_module_s() {
        let member = [
            ("Cargo.toml", "[workspace]\nmembers = [\"rt\"]\n"),
            ("rt/Cargo.toml", "[package]\nname = \"a\"\nedition = \"2024\"\n"),
            ("rt/src/main.rs", "mod cli;\nfn main() {}\n"),
            ("rt/src/cli.rs", USES),
            ("rt/src/rt.rs", ""),
        ];
        let lib = format!("{LEVEL}{MODS}mods!(rt);\npub async fn f() {{}}\n");
        assert_eq!(found(&[&member[..], &[("rt/src/lib.rs", lib.as_str())]].concat(), Lint::UnusedAsync), ["rt/src/lib.rs:4"]);
    }

    #[test]
    fn each_crate_of_a_package_has_its_names_looked_for() {
        let test = format!("{LEVEL}mod common;\nasync fn named() {{}}\nasync fn not_named() {{}}\n");
        let files = [("tests/t.rs", test.as_str()), ("tests/common/mod.rs", "pub fn h() { let _ = crate::named; }\n")];
        assert_eq!(unused("", &files, &[]), ["src/lib.rs:3", "tests/t.rs:4"]);
    }

    /// Each test of a package is a crate, and all have the same files beside them: those are looked at once.
    #[test]
    fn the_files_beside_many_crates_are_read_once() {
        let files = ["tests/a.rs", "tests/ui/b.rs"].map(|p| (PathBuf::from(p), b"fn g() { h(f); }".to_vec()));
        let files = Memory::new(files);
        let (texts, load) = (Texts::new(&files, None), || HashSet::from([PathBuf::from("tests/a.rs")]));
        let tree = Tree::new(&files, &texts, &load);
        let [one, two] = [(); 2].map(|()| tree.beside(Path::new("tests")));
        assert!(Arc::ptr_eq(&one, &two));
        assert_eq!((one.free.as_slice(), one.unknown), ([PathBuf::from("tests/ui/b.rs")].as_slice(), false));
        let wanted = Wanted::new(BTreeSet::from(["f".to_string()]));
        let [first, again] = [(); 2].map(|()| texts.scan_all(&one, &wanted));
        assert!(Arc::ptr_eq(&first, &again));
        assert_eq!(*first, Some(HashSet::from(["f".to_string()])));
    }
}
