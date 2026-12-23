//! What the macros that a crate calls do to it where its own text doesn't show it: a macro of another package of the tree, or of
//! another file, that uses one of its names or loads a file ([`crate::syntax::uses::macros`] reads one file's).
//!
//! Only a name that would be a finding is asked for, after all else let it through: the packages that a crate depends on are read
//! for that alone. A macro of a package that isn't in the tree can't be read, and is taken for one that knows none of the names.

use crate::files::Files;
use crate::krate::Crate;
use crate::manifest;
use crate::modtree::inside;
use crate::needed::dependencies;
use crate::outline::after_lines;
use crate::syntax::uses::macros::{Loads, Rule, of_proc_macros};
use crate::syntax::uses::mentions::Scan;
use crate::targets::targets;
use crate::texts::{Texts, Wanted};
use std::cell::OnceCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use toml::Value;

/// A package that another depends on by its path.
pub(crate) struct Dependency {
    /// Those of its library.
    files: Vec<PathBuf>,
    is_proc: bool,
}

/// The packages of the tree that the one in `package` depends on by a path, and those that these do.
pub(crate) fn dependencies_of(package: &Path, files: &dyn Files) -> Vec<Dependency> {
    let root = files.root();
    let read = |dir: &Path| files.text(&dir.join("Cargo.toml")).map_or_default(|text| manifest::table(&text));
    let of_root = read(root);
    let mut seen = HashSet::from([package.to_path_buf()]);
    let (mut todo, mut out) = (vec![package.to_path_buf()], Vec::new());
    while let Some(dir) = todo.pop() {
        let doc = read(&dir);
        if dir != package
            && let Some(lib) = targets(&dir, files).into_iter().find(|t| t.lib)
        {
            let of_lib = lib.root.parent().unwrap_or(Path::new(""));
            // The paths are sorted, so those in a directory are together.
            let from = files.paths().partition_point(|p| p.as_path() < of_lib);
            let below = files.paths()[from..].iter().take_while(|p| p.starts_with(of_lib));
            let says = |key: &str| doc.get("lib").and_then(|lib| lib.get(key)).and_then(Value::as_bool) == Some(true);
            out.push(Dependency {
                files: below.filter(|p| p.extension().is_some_and(|e| e == "rs")).cloned().collect(),
                is_proc: says("proc-macro") || says("proc_macro"),
            });
        }
        let named = dependencies(&doc, &dir, &of_root, root).into_iter().map(|(to, _)| to);
        todo.extend(named.filter(|to| inside(root, to) && seen.insert(to.clone())));
    }
    out
}

/// What the macros that a crate may call say of some names.
pub(crate) struct Macros {
    /// Those of the crate's own files, then those of the packages that it depends on.
    rules: Vec<Rule>,
    own: usize,
    /// The crate's files.
    files: HashMap<PathBuf, Scan>,
    /// The names that a macro takes from a call in any of them, and whether a macro may load a file from anywhere: found once for
    /// all names.
    all_taken: OnceCell<(HashSet<String>, bool)>,
    /// See [`Macros::load_beside`].
    beside: OnceCell<bool>,
}

/// Macros by their names: those that are called with a `!`, and those that an attribute or a derive may name.
#[derive(Default)]
struct Named<'a> {
    called: HashSet<&'a str>,
    attributes: HashSet<&'a str>,
}

impl Named<'_> {
    fn is_empty(&self) -> bool {
        self.called.is_empty() && self.attributes.is_empty()
    }

    /// Does `text` call one of them?
    fn is_in(&self, text: &str) -> bool {
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let any = |names: &HashSet<&str>, follows: &dyn Fn(&str) -> bool| {
            names.iter().filter(|name| !name.is_empty()).any(|name| {
                text.match_indices(name).any(|(at, _)| {
                    let after = &text[at + name.len()..];
                    !text[..at].ends_with(is_word) && !after.starts_with(is_word) && follows(after)
                })
            })
        };
        // A comment between the name and its `!` may be a call.
        any(&self.called, &|after| after_lines(after).starts_with(['!', '/'])) || any(&self.attributes, &|_| true)
    }
}

impl Macros {
    /// Those that a crate of the files `files` may call, when it depends on `outside`. `scan` reads a file for the names of `wanted`.
    pub(crate) fn read<'p>(
        files: impl IntoIterator<Item = &'p Path>,
        outside: &[Dependency],
        wanted: &Wanted,
        texts: &Texts<'_>,
        scan: &dyn Fn(&Path) -> Option<Scan>,
    ) -> Macros {
        let files: HashMap<PathBuf, Scan> = files.into_iter().filter_map(|f| Some((f.to_path_buf(), scan(f)?))).collect();
        let mut rules: Vec<Rule> = files.values().flat_map(|s| s.rules.iter().cloned()).collect();
        let own = rules.len();
        for package in outside {
            if package.is_proc {
                let (mut names, mut all) = (Vec::new(), Rule::default());
                for text in package.files.iter().filter_map(|f| texts.read(f)) {
                    let (more, rule) = of_proc_macros(&text, &|name| wanted.has(name));
                    names.extend(more);
                    all.named.extend(rule.named);
                    all.loads = all.loads.max(rule.loads);
                }
                rules.extend(names.into_iter().map(|name| Rule { name, is_proc: true, ..all.clone() }));
            } else {
                rules.extend(package.files.iter().filter_map(|f| scan(f)).flat_map(|s| s.rules));
            }
        }
        Macros { rules, own, files, all_taken: OnceCell::new(), beside: OnceCell::new() }
    }

    /// The macros that `starts` says yes to, and those that call one of them.
    fn reaching(&self, starts: impl Fn(usize, &Rule) -> bool) -> Named<'_> {
        let mut found: Vec<bool> = self.rules.iter().enumerate().map(|(i, rule)| starts(i, rule)).collect();
        let mut out = Named::default();
        loop {
            let mut more = false;
            for (rule, _) in self.rules.iter().zip(&found).filter(|(_, found)| **found) {
                more |= out.called.insert(&rule.name);
                if rule.is_proc {
                    out.attributes.insert(&rule.name);
                }
            }
            if !more {
                return out;
            }
            for (rule, found) in self.rules.iter().zip(&mut found) {
                *found = *found || rule.calls.iter().any(|name| out.called.contains(name.as_str()));
            }
        }
    }

    /// Does the crate call one of `named`?
    fn calls(&self, named: &Named<'_>, texts: &Texts<'_>) -> bool {
        !named.is_empty() && self.files.keys().any(|f| texts.read(f).is_none_or(|text| named.is_in(&text)))
    }

    /// The names in `scan` whose call a macro takes apart, and whether one calls the `include` that it is given.
    fn taken<'s>(&self, scan: &'s Scan) -> (impl Iterator<Item = &'s String>, bool) {
        let includes = scan.given_include.iter().any(|to| self.rules.iter().any(|rule| rule.calls_given && rule.name == *to));
        (scan.given.iter().filter(|(to, _)| self.rules.iter().any(|rule| rule.apart && rule.name == *to)).map(|(_, name)| name), includes)
    }

    /// May a macro that the file `path` calls use the name `name`, which only that file can say?
    pub(crate) fn may_use_in(&self, path: &Path, name: &str, texts: &Texts<'_>) -> bool {
        let Some(scan) = self.files.get(path) else { return false };
        let (mut taken, includes) = self.taken(scan);
        if scan.includes || includes || taken.any(|taken| taken == name) {
            return true;
        }
        let named = self.reaching(|_, rule| rule.named.contains(name) || rule.loads == Loads::Anywhere);
        !named.is_empty() && texts.read(path).is_none_or(|text| named.is_in(&text))
    }

    /// May a macro use `name` where the crate's own text doesn't: one of another package, or one that takes its call apart?
    pub(crate) fn may_use(&self, name: &str, texts: &Texts<'_>) -> bool {
        let (taken, any) = self.all_taken.get_or_init(|| {
            let of_files: Vec<_> = self.files.values().map(|scan| self.taken(scan)).collect();
            let any = of_files.iter().any(|(_, includes)| *includes) || self.call_one_that_loads(Loads::Anywhere, texts);
            (of_files.into_iter().flat_map(|(names, _)| names).cloned().collect(), any)
        });
        *any || taken.contains(name) || self.calls(&self.reaching(|i, rule| i >= self.own && rule.named.contains(name)), texts)
    }

    /// Does the crate call a macro of another package that writes a `mod name;`?
    pub(crate) fn load_beside(&self, texts: &Texts<'_>) -> bool {
        *self.beside.get_or_init(|| self.call_one_that_loads(Loads::Beside, texts))
    }

    fn call_one_that_loads(&self, loads: Loads, texts: &Texts<'_>) -> bool {
        self.calls(&self.reaching(|i, rule| i >= self.own && rule.loads == loads), texts)
    }
}

/// The directory of the package that `krate` is in: that of the nearest manifest above its root.
pub(crate) fn package_of<'a>(krate: &Crate<'a>, files: &dyn Files) -> Option<&'a Path> {
    let root = krate.modules.first()?.file;
    root.ancestors().skip(1).take_while(|dir| inside(files.root(), dir)).find(|dir| files.has(&dir.join("Cargo.toml")))
}

/// The names of one lint's question.
pub(crate) fn only(name: &str) -> Wanted {
    Wanted::new(BTreeSet::from([name.to_string()]))
}

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::crate_lints::tests::found;

    // What clippy says in each of these is from real clippy 1.100.1 (2026-12-23), in a package with `ext` and `pm` as dependencies.

    const F: &str = "pub async fn f() {}\n";
    const E: &str = "pub enum E { A, #[doc(hidden)] __H }\n";
    const USES: &str = "pub fn h() { let _ = crate::f; }\n";
    const PM: &str = "#[proc_macro_attribute] pub fn load(_: T, i: T) -> T { \"mod rt;\".parse() }\n\
                      #[proc_macro_derive(Load)] pub fn d(_: T) -> T { \"mod rt;\".parse() }\n";

    /// Whether `lib`, with the `macro_rules!` of `ext` and the other `files`, has a finding of `lint`.
    fn reported(lint: Lint, lib: &str, ext: &str, files: &[(&str, &str)]) -> bool {
        let manifest = "[package]\nname = \"a\"\nedition = \"2024\"\n[dependencies]\next.path = \"ext\"\npm.path = \"pm\"\n";
        let lib = format!("#![warn(clippy::unused_async)]\n{lib}");
        let all = [
            ("Cargo.toml", manifest),
            ("src/lib.rs", lib.as_str()),
            ("ext/Cargo.toml", "[package]\nname = \"ext\"\nedition = \"2024\"\n"),
            ("ext/src/lib.rs", ext),
            ("pm/Cargo.toml", "[package]\nname = \"pm\"\nedition = \"2024\"\n[lib]\nproc-macro = true\n"),
            ("pm/src/lib.rs", PM),
        ];
        !found(&[&all[..], files].concat(), lint).is_empty()
    }

    fn unused(lib: &str, ext: &str, files: &[(&str, &str)]) -> bool {
        reported(Lint::UnusedAsync, lib, ext, files)
    }

    fn rule(name: &str, body: &str) -> String {
        format!("#[macro_export] macro_rules! {name} {{ () => {{ {body} }} }}\n")
    }

    #[test]
    fn a_macro_of_another_package_may_name_a_function() {
        let lib = format!("{F}pub fn b() {{ ext::m!(); }}\n");
        assert!(!unused(&lib, &rule("m", "let _ = crate::f;"), &[]));
        assert!(!unused(&lib, &(rule("inner", "let _ = crate::f;") + &rule("m", "$crate::inner!()")), &[]));
        assert!(!unused(&lib, &rule("m", "include!(\"x.in\");"), &[]));
        assert!(!unused("pub fn b() { ext::m!(); }\nasync fn f() {}\n", &rule("m", "let _ = f;"), &[]));
        // One that calls it, one that isn't called, and one that has nothing of it.
        assert!(unused(&lib, &rule("m", "let _ = crate::f();"), &[]));
        assert!(unused(&lib, &(rule("other", "let _ = crate::f; include!(\"x.in\");") + &rule("m", "")), &[]));
        assert!(unused("pub fn b() { ext::m!(); }\nasync fn f() {}\n", &rule("m", "let _ = 1;"), &[]));
    }

    #[test]
    fn a_macro_of_another_package_may_build_a_variant() {
        let of = |body: &str| reported(Lint::ManualNonExhaustive, &format!("{E}pub fn b() {{ ext::m!(); }}\n"), &rule("m", body), &[]);
        assert!(!of("let _ = crate::E::__H;") && !of("include!(\"x.in\");") && of("let _ = 1;"));
    }

    #[test]
    fn a_macro_of_another_package_may_load_a_file() {
        let path = rule("m", "#[path = \"../gen/rt.rs\"] mod rt;");
        assert!(!unused(&format!("ext::m!();\n{F}"), &path, &[("gen/rt.rs", USES)]));
        for lib in ["#[pm::load] pub struct S;\n", "#[derive(pm::Load)] pub struct S;\n"] {
            assert!(!unused(&format!("{lib}{F}"), "", &[("src/rt.rs", USES)]), "{lib}");
            assert!(!unused(&format!("{lib}async fn f() {{}}\n"), "", &[("src/rt.rs", "pub fn h() { let _ = super::f; }\n")]), "{lib}");
            // A file that says nothing of it.
            assert!(unused(&format!("{lib}{F}"), "", &[("src/rt.rs", "")]), "{lib}");
        }
        // One that isn't used loads nothing.
        assert!(unused(F, "", &[("src/rt.rs", USES), ("src/main.rs", "mod rt;\nfn main() {}\n")]));
    }

    #[test]
    fn a_name_that_two_words_of_a_call_make_is_a_mention() {
        for a in ["pub async fn load_a() {}\n", "async fn load_a() {}\n"] {
            assert!(!unused(&format!("{a}pub fn b() {{ ext::cat!(load_ a); }}\n"), "", &[]), "{a}");
            assert!(unused(&format!("{a}pub fn b() {{ ext::cat!(load_ b); }}\n"), "", &[]), "{a}");
        }
        let c = [("src/c.rs", "pub fn b() { ext::cat!(crate::, load_, a); }\n")];
        assert!(!unused("pub async fn load_a() {}\npub mod c;\n", "", &c));
    }

    #[test]
    fn a_private_function_is_named_by_a_macro_of_another_file() {
        let of = |body: &str, x: &str| {
            let m = format!("macro_rules! m {{ {body} }}\npub(crate) fn q() {{ let f = 1; g(f); }}\n");
            let files = [("src/m.rs", m.as_str()), ("src/x.rs", x), ("src/rt.rs", "")];
            unused("#[macro_use] mod m;\npub mod x;\n", "", &files)
        };
        let calls = "async fn f() {}\npub fn b() { m!(); }\n";
        for body in ["() => { let _ = f; }", "() => { #[path = \"rt.rs\"] mod a; }", "() => { include!(\"x.in\") }"] {
            assert!(!of(body, calls), "{body}");
            assert!(of(body, "async fn f() {}\n"), "{body}");
        }
        assert!(of("() => { let _ = 1; }", calls) && of("() => { f() }", calls));
        assert!(!of("() => { let _ = f; }", "async fn f() {}\nmacro_rules! n { () => { m!() } }\npub fn b() { n!(); }\n"));
        // Its call is taken apart there.
        let gives = "async fn f() {}\npub fn b() { m!(f ()); }\n";
        assert!(!of("($n:ident ()) => { let _ = $n; }", gives) && of("($n:ident ()) => { $n() }", gives));
        assert!(!unused("pub fn b() { include!(\"x.in\"); }\nasync fn f() {}\n", "", &[]));
    }

    /// Clippy reports it in the crate whose macro of that name says nothing of it.
    #[test]
    fn a_function_of_two_crates_is_taken_back_when_both_say_so() {
        let main = ("src/main.rs", "#[macro_use] mod m;\nmod x;\nfn main() {}\n");
        let m = ("src/m.rs", "macro_rules! m { () => { let _ = f; } }\n");
        let x = ("src/x.rs", "async fn f() {}\npub fn b() { m!(); }\n");
        let of = |lib: &str| unused(lib, "", &[main, m, x]);
        assert!(of("macro_rules! m { () => { 1 } }\nmod x;\n") && !of("#[macro_use] mod m;\nmod x;\n"));
    }

    #[test]
    fn a_call_that_a_macro_takes_apart_names_its_function() {
        for (rule, reports) in [
            ("($n:ident ()) => { let _ = $n; }", false),
            ("($n:ident $a:tt) => { let _ = $n; }", false),
            ("($n:ident $a:tt) => { let _ = $n $a; }", true),
            ("($n:expr) => { let _ = $n; }", true),
        ] {
            for f in [F, "async fn f() {}\n"] {
                let lib = format!("macro_rules! m {{ {rule} }}\npub fn b() {{ m!(f ()); }}\n{f}");
                assert_eq!(unused(&lib, "", &[]), reports, "{lib}");
            }
        }
    }

    #[test]
    fn the_word_include_may_load_any_file() {
        let of = |lint, word: &str, item: &str| {
            let lib = format!("macro_rules! m {{ ($i:ident) => {{ $i!(\"x.in\") }} }}\npub fn b() {{ m!({word}); }}\n{item}");
            reported(lint, &lib, "", &[])
        };
        for (lint, item) in [(Lint::UnusedAsync, F), (Lint::UnusedAsync, "async fn f() {}\n"), (Lint::ManualNonExhaustive, E)] {
            assert!(!of(lint, "include", item) && of(lint, "println", item), "{item}");
        }
    }

    #[test]
    fn an_enum_of_a_crate_that_lacks_a_file_has_no_finding() {
        let of = |module: &str, files: &[(&str, &str)]| reported(Lint::ManualNonExhaustive, &format!("{module}\n{E}"), "", files);
        assert!(!of("mod gen_x;", &[]) && of("mod gen_x;", &[("src/gen_x.rs", "")]));
        // Code that only tests have builds nothing for the other build.
        assert!(of("#[cfg(test)] mod gen_x;", &[]));
    }
}
