//! The path of each file's module in its crate, for the findings that name a type by it
//! ([`crate::syntax::impls::HERE`]). A file doesn't say it, so it is put there after the cache, which has what the text says, and only
//! looked for when a finding asks.

use crate::files::Files;
use crate::modtree::{ModTree, Summary, may_load};
use crate::syntax::impls::{HERE, raw};
use crate::{Finding, Lint};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// The lints whose findings may name a type.
fn names_a_type(lint: Lint) -> bool {
    matches!(lint, Lint::FromOverInto | Lint::InherentToString | Lint::InherentToStringShadowDisplay)
}

/// Put the paths of their files' modules in `findings`, each with its file's path from the root of `files`.
pub(crate) fn settle(findings: &mut [(String, Finding)], tree: &ModTree, summaries: &HashMap<PathBuf, Summary>, files: &dyn Files) {
    let mut asking = findings.iter_mut().filter(|(_, f)| names_a_type(f.lint)).peekable();
    if asking.peek().is_none() {
        return;
    }
    crate::work::metered("suggestions", || {
        let mut paths = Paths::new(tree, summaries, files);
        for (file, finding) in asking {
            put(finding, &paths.of(&files.root().join(&*file)));
        }
    });
}

/// [`settle`] for a file that is a crate's root.
pub(crate) fn settle_in_root(findings: &mut [Finding]) {
    findings.iter_mut().filter(|f| names_a_type(f.lint)).for_each(|f| put(f, ""));
}

fn put(finding: &mut Finding, path: &str) {
    let filled = |text: &str| text.replace(HERE, path);
    finding.message = filled(&finding.message);
    if let Some(suggestion) = &mut finding.suggestion {
        suggestion.help = filled(&suggestion.help).into();
        suggestion.before.iter_mut().for_each(|help| *help = filled(help).into());
    }
}

/// Which `mod`s load each file, and what was worked out from that.
struct Paths<'a> {
    tree: &'a ModTree,
    /// For each file, those that load it, each with the path of the module there.
    loaded: HashMap<PathBuf, BTreeSet<(&'a Path, String)>>,
    known: BTreeMap<PathBuf, BTreeSet<String>>,
}

/// How many files a file may be in, as in [`crate::modtree`].
const DEEPEST: usize = 64;

impl<'a> Paths<'a> {
    fn new(tree: &'a ModTree, summaries: &'a HashMap<PathBuf, Summary>, files: &dyn Files) -> Paths<'a> {
        let mut loaded: HashMap<PathBuf, BTreeSet<(&Path, String)>> = HashMap::new();
        for (file, summary) in summaries {
            let ways: BTreeSet<bool> = tree.views(file).iter().map(|(_, view)| view.mod_rs).collect();
            for (mod_rs, decl) in ways.iter().flat_map(|mod_rs| summary.mods.iter().map(move |decl| (*mod_rs, decl))) {
                for (child, _) in may_load(file, mod_rs, decl, files) {
                    let name = decl.inline.iter().map(|one| &one.name).chain([&decl.name]).map(|name| format!("{}::", raw(name))).collect();
                    loaded.entry(child).or_default().insert((file, name));
                }
            }
        }
        Paths { tree, loaded, known: BTreeMap::new() }
    }

    /// The path of the module that `file` is, with `::` after it. It is empty for a root, and for a file with more than one path or with none
    /// that is known: a type goes by its path in the file then.
    fn of(&mut self, file: &Path) -> String {
        let mut all = self.all(file, 0).into_iter();
        all.next().filter(|_| all.next().is_none()).unwrap_or_default()
    }

    /// Two of the paths, if there are as many: more say nothing more.
    fn all(&mut self, file: &Path, depth: usize) -> BTreeSet<String> {
        if let Some(known) = self.known.get(file) {
            return known.clone();
        }
        // For a file that loads itself, by others.
        self.known.insert(file.to_path_buf(), BTreeSet::new());
        let mut out = BTreeSet::new();
        if self.tree.views(file).iter().any(|(_, view)| view.of_mod.is_none()) {
            out.insert(String::new());
        }
        if depth < DEEPEST {
            for (from, name) in self.loaded.get(file).cloned().unwrap_or_default() {
                out.extend(self.all(from, depth + 1).into_iter().map(|path| path + &name));
            }
        }
        while out.len() > 2 {
            out.pop_last();
        }
        self.known.insert(file.to_path_buf(), out.clone());
        out
    }
}

#[cfg(test)]
mod tests {
    use crate::files::Memory;
    use crate::{Cache, Config, lint_files};
    use std::path::PathBuf;

    /// What the findings of the lints that name a type say in a package with `files`, with the last help of each.
    fn said(files: &[(&str, &str)]) -> Vec<String> {
        let config = Config::with_every_preview();
        let manifest = ("Cargo.toml", "[package]\nname = \"p\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
        let files = [manifest].into_iter().chain(files.iter().copied()).map(|(path, text)| (PathBuf::from(path), text.as_bytes().to_vec()));
        let mut cache = Cache::default();
        let source = Memory::new(files);
        let first = lint_files(&source, &config, &mut cache, 1);
        // What the cache answers is filled in too.
        assert_eq!(lint_files(&source, &config, &mut cache, 1).findings, first.findings);
        let found = first.findings.into_iter().filter(|(_, f)| super::names_a_type(f.lint));
        found.map(|(path, f)| format!("{path}: {}", f.suggestion.map_or(f.message, |s| s.help.into()))).collect()
    }

    const INTO: &str = "pub struct S;\nimpl Into<u8> for S { fn into(self) -> u8 { 0 } }\n";

    #[test]
    fn a_type_goes_by_its_path_in_the_crate() {
        let found = said(&[
            ("src/lib.rs", "pub mod a;\npub mod r#type;\n"),
            ("src/a.rs", "pub mod inner { pub mod b; }\n"),
            ("src/a/inner/b.rs", INTO),
            ("src/type.rs", "pub struct S;\nimpl S { pub fn to_string(&self) -> String { String::new() } }\n"),
        ]);
        assert_eq!(
            found,
            [
                "src/a/inner/b.rs: replace the `Into` implementation with `From<a::inner::b::S>`",
                "src/type.rs: implement trait `Display` for type `r#type::S` instead",
            ]
        );
    }

    #[test]
    fn two_crates_may_have_a_file_by_one_path() {
        let found = said(&[("src/lib.rs", "pub mod a;\n"), ("src/main.rs", "mod a;\nfn main() {}\n"), ("src/a.rs", INTO)]);
        assert_eq!(found, ["src/a.rs: replace the `Into` implementation with `From<a::S>`"]);
    }

    #[test]
    fn a_file_with_two_paths_has_none() {
        let found = said(&[("src/lib.rs", "pub mod a;\n#[path = \"a.rs\"]\npub mod b;\n"), ("src/a.rs", INTO)]);
        assert_eq!(found.first().map(String::as_str), Some("src/a.rs: replace the `Into` implementation with `From<S>`"));
        assert!(found.iter().all(|f| f == "src/a.rs: replace the `Into` implementation with `From<S>`"), "{found:?}");
    }

    #[test]
    fn a_type_in_a_body_and_one_in_a_tuple_have_a_path_too() {
        let body = "pub struct T;\nfn f() { struct S; impl Into<u8> for S { fn into(self) -> u8 { 0 } } }\n\
                    impl Into<T> for (u8, T) { fn into(self) -> T { T } }\n";
        let found = said(&[("src/lib.rs", "pub mod a;\n"), ("src/a.rs", body)]);
        let with = |ty: &str| format!("src/a.rs: replace the `Into` implementation with `From<{ty}>`");
        assert_eq!(found, [with("a::f::S"), with("(u8, a::T)")]);
    }
}
