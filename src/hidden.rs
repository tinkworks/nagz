//! The files that a crate may have and its walk ([`crate::krate`]) doesn't load, because a macro writes their `mod`:
//! `cfg_rt! { pub mod runtime; }`, `modules!(a b)` with a `mod $name;` in it, a proc macro that lists a directory.
//!
//! What a macro writes isn't known, so this doesn't guess at it: every file beside the crate's may be one of its modules, one that
//! another crate loads too. A lint that asks whether any code of the crate does something reads them all, and says nothing where a
//! module's file may be elsewhere.

use crate::files::{Files, skipped};
use crate::item_names::{Built, built_in};
use crate::krate::Crate;
use crate::macros::{Dependency, dependencies_of, package_of};
use crate::outline::{Item, may_give_a_path};
use crate::reexports::Manifests;
use crate::texts::Texts;
use crate::trail::Trail;
use std::cell::OnceCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// What is in a directory: found once for all the crates that have files there, such as a package's tests.
pub(crate) struct Beside {
    pub(crate) dir: PathBuf,
    /// Its Rust files, at any depth: those of the crate that asks too.
    pub(crate) files: Vec<PathBuf>,
    /// Those of `files` that may load one from anywhere.
    loaders: Vec<PathBuf>,
    /// A module's file may be in it that isn't listed.
    omits: bool,
    /// What [`Beside::built`] found, by the variant.
    built: Mutex<HashMap<String, Arc<OnceLock<Arc<Built>>>>>,
}

impl Beside {
    /// The enums of which one of the files builds a variant `variant`, found once for all the crates that ask.
    pub(crate) fn built(&self, variant: &str, texts: &Texts<'_>) -> Arc<Built> {
        let of_variant = self.built.lock().unwrap_or_else(PoisonError::into_inner).entry(variant.to_string()).or_default().clone();
        of_variant.get_or_init(|| Arc::new(built_in(self.files.iter().map(PathBuf::as_path), variant, texts))).clone()
    }
}

/// The files that the macros of a crate may load, and those of the crate that are beside them.
#[derive(Default)]
pub(crate) struct Hidden {
    pub(crate) beside: Vec<Arc<Beside>>,
}

impl Hidden {
    pub(crate) fn files(&self) -> impl Iterator<Item = &Path> {
        self.beside.iter().flat_map(|b| &b.files).map(PathBuf::as_path)
    }
}

/// The macros of std's that are called in the place of an item and load no file.
const LOAD_NONE: &[&str] = &["compile_error", "thread_local"];

/// The files of a tree, by directory.
pub(crate) struct Tree<'a> {
    files: &'a dyn Files,
    texts: &'a Texts<'a>,
    dirs: Mutex<HashMap<PathBuf, Arc<OnceLock<Arc<Beside>>>>>,
    /// What [`Tree::outside`] found, by the package.
    outside: Mutex<HashMap<PathBuf, Arc<OnceLock<Vec<Dependency>>>>>,
}

impl<'a> Tree<'a> {
    pub(crate) fn new(files: &'a dyn Files, texts: &'a Texts<'a>) -> Tree<'a> {
        Tree { files, texts, dirs: Mutex::default(), outside: Mutex::default() }
    }

    pub(crate) fn root(&self) -> &Path {
        self.files.root()
    }

    /// The packages of the tree that the one of `krate` depends on, found once for all its crates.
    pub(crate) fn outside(&self, krate: &Crate<'_>) -> Arc<OnceLock<Vec<Dependency>>> {
        let package = package_of(krate, self.files).unwrap_or(Path::new(""));
        let of_package = self.outside.lock().unwrap_or_else(PoisonError::into_inner).entry(package.to_path_buf()).or_default().clone();
        of_package.get_or_init(|| dependencies_of(package, self.files));
        of_package
    }

    /// The names that the manifest of the package of `krate` gives its dependencies, as the code has them.
    pub(crate) fn dependency_names(&self, krate: &Crate<'_>) -> BTreeSet<String> {
        package_of(krate, self.files).map_or_default(|package| Manifests::new(self.files).names(package))
    }

    pub(crate) fn beside(&self, dir: &Path) -> Arc<Beside> {
        let of_dir = self.dirs.lock().unwrap_or_else(PoisonError::into_inner).entry(dir.to_path_buf()).or_default().clone();
        of_dir.get_or_init(|| Arc::new(self.look(dir))).clone()
    }

    fn look(&self, dir: &Path) -> Beside {
        if self.files.omits(dir) {
            return Beside { dir: dir.to_path_buf(), files: Vec::new(), loaders: Vec::new(), omits: true, built: Mutex::default() };
        }
        // The paths are sorted, so those in a directory are together.
        let from = self.files.paths().partition_point(|p| p.as_path() < dir);
        let below = self.files.paths()[from..].iter().take_while(|p| p.starts_with(dir));
        let files: Vec<PathBuf> = below.filter(|p| p.extension().is_some_and(|e| e == "rs")).cloned().collect();
        let loaders = files.iter().filter(|p| self.may_load_any(p)).cloned().collect();
        Beside { dir: dir.to_path_buf(), files, loaders, omits: false, built: Mutex::default() }
    }

    /// Whether the file `path` may load one from anywhere, as it names its modules' files itself, or can't be read.
    fn may_load_any(&self, path: &Path) -> bool {
        self.texts.read(path).is_none_or(|text| may_give_a_path(&text))
    }

    /// The files that the macros of `krate` may load, or `None` when they may be anywhere: a macro has an `include!`, a
    /// `path = ..` or the `mod` of a file that isn't there, or the tree has directories that it doesn't list. `tests` says whether
    /// code that only tests have counts, and `called` that a macro which writes a `mod` is called, whatever the crate's text says.
    pub(crate) fn hidden(&self, krate: &Crate<'_>, tests: bool, called: bool) -> Option<Hidden> {
        self.hidden_but(krate, tests, called, &|_| false)
    }

    /// [`Tree::hidden`], without the calls whose own `cfg`s `is_off` says yes to: those that no build has load nothing.
    pub(crate) fn hidden_but(&self, krate: &Crate<'_>, tests: bool, mut called: bool, is_off: &dyn Fn(&Trail) -> bool) -> Option<Hidden> {
        let files = self.files;
        let mut writes = false;
        let modules = || krate.modules.iter().filter(|m| tests || !m.attrs.test);
        // A `macro_rules!` that has the name of one of std's and writes something.
        let defined = |item: &Item| if let Item::MacroDef { name, .. } = item { Some(name.clone()) } else { None };
        let own: HashSet<String> = krate.modules.iter().flat_map(|m| m.items).filter_map(defined).collect();
        for m in modules() {
            for item in m.items {
                // With a `path`, one that is called in a body may load a file too.
                let anywhere = match item {
                    Item::Macro { cfg, .. } if !cfg.is_empty() && is_off(cfg) => false,
                    // One of the name that another file has and that writes something may be what is called.
                    Item::Macro { name, plain: true, .. } if !own.contains(name.as_str()) => false,
                    Item::Macro { name, words, mods, paths, .. } => {
                        called |= !LOAD_NONE.contains(&name.as_str()) || !mods.is_empty() || own.contains(name.as_str());
                        *paths || words.iter().any(|w| w == "include") || {
                            let dir = OnceCell::new();
                            let dir = || dir.get_or_init(|| m.dir.children(files));
                            let there =
                                |name: &String| files.has(&dir().join(format!("{name}.rs"))) || files.has(&dir().join(name).join("mod.rs"));
                            !mods.iter().all(there)
                        }
                    }
                    Item::MacroDef { mods, paths, .. } => {
                        writes |= mods;
                        *paths
                    }
                    _ => false,
                };
                if anywhere {
                    return None;
                }
            }
        }
        // Without one it can't: rustc refuses the `mod name;` of a file in a body.
        if !called {
            return Some(Hidden::default());
        }
        let own: HashSet<&Path> = modules().map(|m| m.file).collect();
        // An inline module with a `#[path]` has its files in a directory that none of the crate's may be in.
        let mut dirs: BTreeSet<PathBuf> = own.iter().filter_map(|f| f.parent()).map(Path::to_path_buf).collect();
        if !dirs.iter().all(|dir| self.is_listed(dir)) {
            return None;
        }
        // One by one, and only those in none of the others are kept: a crate has one for each of its modules.
        for dir in modules().filter(|m| !m.block).map(|m| m.dir.children(files)) {
            if !self.is_listed(&dir) {
                return None;
            }
            if !dir.ancestors().any(|a| dirs.contains(a)) {
                dirs.insert(dir);
            }
        }
        let of_all = dirs.iter().filter(|d| !d.ancestors().skip(1).any(|a| dirs.contains(a)));
        let hidden = Hidden { beside: of_all.map(|dir| self.beside(dir)).collect() };
        // What the walk follows of the crate's own files, it has.
        if hidden.beside.iter().any(|b| b.omits || b.loaders.iter().any(|p| !own.contains(p.as_path()))) {
            return None;
        }
        // A `mod $name;` of a file that isn't here.
        (!writes || hidden.files().any(|p| !own.contains(p))).then_some(hidden)
    }

    /// Whether the files in `dir` are among the tree's: it is in the tree, and neither it nor one above it is a link or a directory that
    /// a listing leaves out (`vendor/`, `.gen/`, what `cargo vendor` wrote).
    fn is_listed(&self, dir: &Path) -> bool {
        let root = self.files.root();
        let Ok(inside) = dir.strip_prefix(root) else { return false };
        let is_link = |a: &Path| !a.as_os_str().is_empty() && self.files.link_to(&root.join(a)).is_some();
        !self.files.left_out(dir)
            && !inside.components().any(|c| c == Component::ParentDir || skipped(c.as_os_str()))
            && !inside.ancestors().any(is_link)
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
    fn a_call_of_the_files_own_macro_that_writes_no_module_loads_none() {
        let beside = [("src/a.rs", ""), ("src/bin/b/main.rs", "#[path = \"c.rs\"]\nmod d;\nfn main() {}\n"), ("src/bin/b/c.rs", "")];
        let of = |head: &str| unused(head, &beside, &[]).len();
        for told in
            ["macro_rules! m { () => { pub fn g() {} } }\nm!();", "macro_rules! m { ($n:ident) => { pub fn $n() {} } }\nmod n { m!(g); }"]
        {
            assert_eq!(of(told), 1, "{told}");
        }
        for not in [
            "m!();",
            "m!();\nmacro_rules! m { () => { pub fn g() {} } }",
            "mod n { macro_rules! m { () => {} } }\nm!();",
            "macro_rules! m { () => { other::n!(); } }\nm!();",
            "macro_rules! m { () => { #[other::n] pub struct S; } }\nm!();",
            "#[cfg(unix)]\nmacro_rules! m { () => {} }\nm!();",
            "macro_rules! m { () => {} }\nmacro_rules! m { () => { other::n!(); } }\nm!();",
            "macro_rules! m { () => {} }\nother::m!();",
            "macro_rules! m { ($($t:tt)*) => { $($t)* } }\nm! { other::n!(); }",
            "macro_rules! m { () => {} }\n#[other::adds_a_mod]\nm!();",
        ] {
            assert_eq!(of(not), 0, "{not}");
        }
        // Another file has one of the name that writes something, which the call may be of.
        for (writes, count) in [("other::n!();", 0), ("#[other::n] pub struct S;", 0), ("pub struct S;", 1)] {
            let a = format!("macro_rules! m {{ () => {{ {writes} }} }}\n");
            let other = [&beside[1..], &[("src/a.rs", a.as_str())]].concat();
            assert_eq!(unused("macro_rules! m { () => {} }\n#[macro_use]\nmod a;\nm!();", &other, &[]).len(), count, "{writes}");
        }
    }

    #[test]
    fn a_module_behind_a_link_may_name_anything() {
        let mods = format!("{MODS}mods!(a rt);");
        let there = [("src/a.rs", ""), ("shared/rt/mod.rs", USES)];
        assert_eq!(unused(&mods, &there, &[("src/rt", "../shared/rt")]), [""; 0]);
        assert_eq!(unused("other::all!();", &there, &[("src/rt", "../shared/rt")]), [""; 0]);
        // A link out of the tree: what is there can't be read, which a run says of a module that it is seen to be.
        assert_eq!(unused("other::all!();", &[("src/a.rs", "")], &[("src/rt", "../../rt")]), [""; 0]);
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
            "pub fn b() { macro_rules! m { ($k:ident $p:literal) => { #[$k = $p] mod a; } } m!(path \"rt.rs\"); }",
        ];
        for body in bodies {
            assert_eq!(unused(body, &[("src/rt.rs", USES), ("src/d/c.rs", USES)], &[]), [""; 0], "{body}");
        }
        for body in [
            "pub fn b() { info!(a, path = \"x\"); let path = \"x.rs\"; }",
            "#[serde(path = \"x.rs\")]\npub fn b() {}",
            "pub fn b() { #[a(path = \"x.rs\")] fn c() {} }",
            "pub fn b() { macro_rules! m { ($k:ident $p:literal) => { #[$k = $p] fn a() {} } } m!(doc \"rt.rs\"); }",
        ] {
            assert_eq!(unused(body, &[], &[]).len(), 1, "{body}");
        }
        // With an `unsafe` in the file, the walk follows the `mod`s in bodies.
        let block = "{ #[path = \"rt.rs\"] mod a; 1 }";
        let of =
            |item: &str, rt: &str| unused(&format!("/// # Safety\n/// a\npub unsafe fn u() {{}}\n{item}"), &[("src/rt.rs", rt)], &[]).len();
        for item in [
            format!("pub fn b() -> u8 {block}"),
            format!("#[repr(u8)] pub enum D {{ A = {block} }}"),
            format!("pub struct G<const N: usize = {block}>;"),
            format!("pub struct G([u8; {block}]);"),
            format!("pub struct G<const N: usize>;\nimpl G<{block}> {{ pub fn z() {{}} }}"),
        ] {
            assert_eq!((of(&item, USES), of(&item, "")), (0, 1), "{item}");
        }
        // Not in a foreign item's type.
        assert_eq!(of(&format!("unsafe extern \"C\" {{ pub static Q: [u8; {block}]; }}"), USES), 0);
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
        assert_eq!(of("#[path // c\n= \"../o/rt.rs\"]\nmod rt;\n"), 0);
        assert_eq!(of("pub fn q() { include // c\n!(\"x.in\"); }\n"), 0);
        assert_eq!(of("// what to include // or\n// the path // or\npub fn q() {}\n"), 1);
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

    /// The walk loads a file from a directory that no listing has, and a macro in it loads the one beside it.
    #[test]
    fn a_crate_with_a_file_in_a_directory_that_is_not_listed_is_silent() {
        for dir in ["vendor", ".gen", "target", "o/node_modules"] {
            let a = format!("{CFG_RT}#[path = \"../{dir}/a.rs\"]\nmod a;");
            let files = [(format!("{dir}/a.rs"), "cfg_rt! { mod rt; }\n"), (format!("{dir}/rt.rs"), USES), ("src/z.rs".into(), "")];
            let files = files.each_ref().map(|(p, t)| (p.as_str(), *t));
            assert_eq!(unused(&a, &files, &[]), [""; 0], "{dir}");
            let inline = format!("{MODS}#[path = \"../{dir}\"]\nmod a {{ mods!(rt); }}");
            assert_eq!(unused(&inline, &files, &[]), [""; 0], "{dir}");
            // Without a macro in the place of an item, no file but the walk's is the crate's.
            assert_eq!(unused(&format!("#[path = \"../{dir}\"]\nmod a {{ mod rt; }}"), &[files[1]], &[]), [""; 0], "{dir}");
            assert_eq!(unused(&format!("#[path = \"../{dir}\"]\nmod a {{ mod a; }}"), &[(files[0].0, ""), files[1]], &[]).len(), 1);
        }
        // In a package that `cargo vendor` wrote, whatever its directory is called.
        let of = |checksum: &str| {
            let head = format!("{CFG_RT}#[path = \"../deps/d/src/a.rs\"]\nmod a;");
            let package = [("deps/d/Cargo.toml", "[package]\nname = \"d\"\n"), (checksum, "{}"), ("deps/d/src/lib.rs", "")];
            unused(&head, &[&package[..], &[("deps/d/src/a.rs", "cfg_rt! { mod rt; }\n"), ("deps/d/src/rt.rs", USES)]].concat(), &[])
        };
        assert_eq!((of("deps/d/.cargo-checksum.json"), of("deps/d/other.json")), (vec![], vec![]));
        // Behind a link, whose name only a `#[path]` can say.
        let inline = format!("{MODS}#[path = \"my-dir\"]\nmod a {{ mods!(rt); }}");
        let files = [("shared/rt.rs", USES), ("src/z.rs", "")];
        assert_eq!(unused(&inline, &files, &[("src/my-dir", "../shared")]), [""; 0]);
    }

    #[test]
    fn a_macro_of_a_file_that_a_macro_loads_may_load_one_of_another_crate_s() {
        let head = format!("{CFG_RT}cfg_rt! {{ #[macro_use] mod mac; }}\nload!();");
        let of = |rt| {
            let mac = ("src/mac.rs", "macro_rules! load { () => { mod rt; } }\n");
            unused(&head, &[mac, ("src/rt.rs", rt), ("src/main.rs", "mod rt;\nfn main() {}\n")], &[]).len()
        };
        assert_eq!((of(USES), of("")), (0, 1));
        // Its key is a word of the call.
        let head = format!("{CFG_RT}cfg_rt! {{ #[macro_use] mod mac; }}\nload!(path \"../o/rt.rs\" a);");
        let mac = ("src/mac.rs", "macro_rules! load { ($k:ident $p:literal $n:ident) => { #[$k = $p] mod $n; } }\n");
        assert_eq!(unused(&head, &[mac, ("o/rt.rs", USES)], &[]), [""; 0]);
    }

    #[test]
    fn every_file_beside_the_crate_s_counts_whoever_loads_it() {
        let main = ("src/main.rs", "mod rt;\nfn main() {}\n");
        for inner in ["mods", "other::mods"] {
            let head = format!("{MODS}macro_rules! all {{ () => {{ {inner}!(rt a); }} }}\nall!();");
            assert_eq!(unused(&head, &[main, ("src/rt.rs", USES), ("src/a.rs", "")], &[]), [""; 0], "{inner}");
        }
        // What makes a `#[path]` of a word that its call gives may load a file from anywhere.
        let head = "macro_rules! m { ($k:ident $p:literal $n:ident) => { #[$k = $p] mod $n; } }\nm!(path \"../o/rt.rs\" a);";
        assert_eq!(unused(head, &[("o/rt.rs", USES), ("src/a.rs", "")], &[]), [""; 0]);
        // By a macro of another crate, whose words aren't here.
        assert_eq!(unused("other::all!();", &[main, ("src/rt.rs", USES)], &[]), [""; 0]);
        // Clippy reports this one, as no macro loads the program's module: nagz doesn't guess that from the words of the macros.
        let head = format!("{MODS}macro_rules! all {{ () => {{ mods!(a); println!(\"rt\"); }} }}\nall!();");
        assert_eq!(unused(&head, &[main, ("src/rt.rs", USES), ("src/a.rs", "")], &[]), [""; 0]);
        // With no macro in the place of an item, the program's files aren't asked, and std's own load none.
        for head in ["", "thread_local! { static X: u8 = 1; }", "std::thread_local! { static X: u8 = 1; }"] {
            assert_eq!(unused(head, &[main, ("src/rt.rs", USES)], &[]).len(), 1, "{head}");
        }
        let own = "macro_rules! thread_local { ($($t:tt)*) => { mod rt; } }\nthread_local! { a }";
        assert_eq!(unused(own, &[main, ("src/rt.rs", USES)], &[]), [""; 0]);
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
        let texts = Texts::new(&files, None);
        let tree = Tree::new(&files, &texts);
        let [one, two] = [(); 2].map(|()| tree.beside(Path::new("tests")));
        assert!(Arc::ptr_eq(&one, &two));
        assert_eq!((one.files.as_slice(), one.omits), (["tests/a.rs", "tests/ui/b.rs"].map(PathBuf::from).as_slice(), false));
        let wanted = Wanted::new(BTreeSet::from(["f".to_string()]));
        let [first, again] = [(); 2].map(|()| texts.scan_all(&one, &wanted));
        assert!(Arc::ptr_eq(&first, &again));
        assert!(first.as_ref().as_ref().is_some_and(|names| names.has("f") && !names.has("g")));
    }
}
