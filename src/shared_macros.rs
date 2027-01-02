//! Which `macro_rules!` of a crate's other files a file may call by the name alone. rustc has a macro from its definition on, in the
//! modules after it too, and to the end of the module it is in, or of the one around that when the `mod` has a `#[macro_use]`.
//!
//! A file's [`Scopes`] say where its macros and modules are. Each `mod` is followed from the crates' roots with the names that it has
//! there. A file that is had in several ways has a name only where all of them give it the same macro. A name that this isn't sure of, as a
//! `cfg` or a file that isn't there decides it, is kept as one that nothing is known of: it hides what is before it.
//!
//! [`paths`] has those that a path names.

pub(crate) mod paths;

use crate::files::Files;
use crate::krate::Cut;
use crate::modtree::{Scoped, Scopes, Summary, may_load};
use crate::work::step;
use paths::Paths;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// How many files a file may be in, as in [`crate::modtree`].
const DEEPEST: usize = 64;

/// A definition: its file, and where it is there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Defined<'a> {
    pub(crate) file: &'a Path,
    pub(crate) from: u32,
    pub(crate) to: u32,
}

/// The macros that names have at one place. `None`: which one isn't known.
type Names<'a> = BTreeMap<&'a str, Option<Defined<'a>>>;

/// A macro of another file, and where in this one its name has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Shared<'a> {
    pub(crate) name: &'a str,
    pub(crate) scope: Range<u32>,
    pub(crate) of: Option<Defined<'a>>,
}

/// A file, and whether its modules live beside it.
type Node<'a> = (&'a Path, bool);

/// For each of `files` that some crate has, by the crates' `roots`, the macros of other files that it may call by their names; and those that
/// paths name.
pub(crate) fn shared<'a>(
    files: &'a [(PathBuf, usize)],
    roots: &[PathBuf],
    summaries: &'a HashMap<PathBuf, Summary>,
    source: &dyn Files,
    cut: &Cut,
) -> (HashMap<&'a Path, Vec<Shared<'a>>>, Paths<'a>) {
    let has_rules = |s: &Summary| s.scopes.items.iter().any(|item| matches!(item, Scoped::Rules { .. }));
    if !summaries.values().any(has_rules) {
        return <_>::default();
    }
    let read = files.iter().map(|(path, _)| path.as_path()).collect();
    let mut walk = Walk {
        files: read,
        summaries,
        source,
        below: HashMap::new(),
        handed: HashMap::new(),
        entry: HashMap::new(),
        todo: VecDeque::new(),
        named: HashMap::new(),
    };
    let roots: Vec<&Path> = roots.iter().filter_map(|root| walk.files.get(root.as_path()).copied()).collect();
    for root in &roots {
        walk.enter((root, true), &Rc::default());
    }
    while let Some(node) = walk.todo.pop_front() {
        let names = Rc::clone(&walk.entry[&node]);
        // What it hands on is asked below, when each file has its names.
        let _ = walk.follow(node, names, true);
    }
    let mut out: HashMap<&Path, Vec<Shared<'_>>> = HashMap::new();
    let mut had: HashSet<&Path> = HashSet::new();
    // In the order of the files, so that two runs give the same.
    for node in files.iter().flat_map(|(path, _)| [(path.as_path(), false), (path.as_path(), true)]) {
        let Some(names) = walk.entry.get(&node).map(Rc::clone) else { continue };
        let mut found: Vec<Shared<'_>> = names.iter().map(|(name, of)| Shared { name, scope: 0..u32::MAX, of: *of }).collect();
        // Where any name may be another macro's, none is known.
        match walk.follow(node, names, false) {
            Ok(more) => found.extend(more),
            Err(more) => found = more,
        }
        if !had.insert(node.0) && out.get(node.0).map_or(&[][..], Vec::as_slice) != found {
            // The two ways that its modules are looked for give it other macros.
            let known = out.remove(node.0).unwrap_or_default();
            let places = |of: &[Shared<'a>]| of.iter().map(|one| (one.name, one.scope.clone())).collect::<HashSet<_>>();
            let (in_found, in_known) = (places(&found), places(&known));
            found.extend(known);
            for one in &mut found {
                one.of = None;
                // What both hand on from the same place is another macro than the file's own there, whichever it is.
                let place = (one.name, one.scope.clone());
                if !(in_found.contains(&place) && in_known.contains(&place)) {
                    one.scope = 0..u32::MAX;
                }
            }
        }
        if !found.is_empty() {
            out.insert(node.0, found);
        }
    }
    let paths = Paths::of(&roots, &paths::Read { files: &walk.files, summaries, below: &walk.below, named: &walk.named }, cut);
    (out, paths)
}

struct Walk<'a, 'f> {
    /// Those that are read.
    files: HashSet<&'a Path>,
    summaries: &'a HashMap<PathBuf, Summary>,
    source: &'f dyn Files,
    /// What each `mod name;` of a file loads.
    below: HashMap<Node<'a>, Rc<Vec<Vec<Node<'a>>>>>,
    /// What a file gives to those after a `#[macro_use] mod` that loads it. `None`: any name.
    handed: HashMap<Node<'a>, Option<Rc<Names<'a>>>>,
    /// The names at the start of each file.
    entry: HashMap<Node<'a>, Rc<Names<'a>>>,
    todo: VecDeque<Node<'a>>,
    /// See [`paths::Read`].
    named: HashMap<(Node<'a>, usize), Option<Defined<'a>>>,
}

/// What [`Walk::over`] comes by.
enum Passed<'a> {
    /// A `mod name;`, by its place in [`Summary::mods`].
    File(usize),
    /// A `use name;`, by its place among the file's [`Scoped`]s, with that name.
    Use(usize, &'a str),
}

/// An inline module that is open.
struct Around<'a> {
    before: Rc<Names<'a>>,
    macro_use: bool,
    sure: bool,
    /// Which of the scopes found start in it.
    first: usize,
}

impl<'a> Walk<'a, '_> {
    /// One without a summary has no macro and no module.
    fn scopes(&self, file: &Path) -> &'a Scopes {
        const NONE: &Scopes = &Scopes { macro_use: false, items: Vec::new() };
        self.summaries.get(file).map_or(NONE, |s| &s.scopes)
    }

    /// What the `mod`s of `node` load.
    fn below(&mut self, node: Node<'a>) -> Rc<Vec<Vec<Node<'a>>>> {
        if let Some(known) = self.below.get(&node) {
            return Rc::clone(known);
        }
        let mods = self.summaries.get(node.0).map_or(&[][..], |s| &s.mods);
        let load = |decl| {
            let files = may_load(node.0, node.1, decl, self.source).into_iter();
            files.filter_map(|(file, beside)| Some((*self.files.get(file.as_path())?, beside))).collect()
        };
        let below: Rc<Vec<Vec<Node<'_>>>> = Rc::new(mods.iter().map(load).collect());
        self.below.insert(node, Rc::clone(&below));
        below
    }

    /// `node` is loaded where names have the macros `names`.
    fn enter(&mut self, node: Node<'a>, names: &Rc<Names<'a>>) {
        let Some(had) = self.entry.get_mut(&node) else {
            self.entry.insert(node, Rc::clone(names));
            self.todo.push_back(node);
            return;
        };
        if Rc::ptr_eq(had, names) || had == names {
            return;
        }
        let either: BTreeSet<&str> = had.keys().chain(names.keys()).copied().collect();
        let both = |name| (name, had.get(name).filter(|of| names.get(name) == Some(*of)).copied().flatten());
        let now: Names<'_> = either.into_iter().map(both).collect();
        // A name is only ever added, or no longer known: this ends.
        if now != **had {
            *had = Rc::new(now);
            self.todo.push_back(node);
        }
    }

    /// The macros of the file `node` and of what it loads that those after its `mod` have, when that has a `#[macro_use]`. `within` are the
    /// files that this is asked for.
    fn handed(&mut self, node: Node<'a>, within: &mut Vec<Node<'a>>) -> Option<Rc<Names<'a>>> {
        if let Some(known) = self.handed.get(&node) {
            return known.clone();
        }
        if within.len() >= DEEPEST || within.contains(&node) {
            return None;
        }
        within.push(node);
        let names = self.over(node, Rc::default(), within, &mut |_, _| {}).ok().map(|(names, _)| names);
        within.pop();
        let names = names.map(|names| {
            // Some build may not have the file.
            if self.summaries.get(node.0).is_none_or(|s| s.cfgs.is_empty()) {
                names
            } else {
                Rc::new(names.keys().map(|name| (*name, None)).collect())
            }
        });
        self.handed.insert(node, names.clone());
        names
    }

    /// Go over the file `node`, which starts with `names`: what its own `#[macro_use] mod`s hand on in it. With `enter`, the files that it
    /// loads are entered. The error is that of [`Walk::over`].
    fn follow(&mut self, node: Node<'a>, names: Rc<Names<'a>>, enter: bool) -> Result<Vec<Shared<'a>>, Vec<Shared<'a>>> {
        let mut loaded = Vec::new();
        let mut named = Vec::new();
        let below = self.below(node);
        let mut each = |passed: Passed<'a>, names: &Rc<Names<'a>>| match passed {
            Passed::File(module) if enter => loaded.extend(below[module].iter().map(|child| (*child, Rc::clone(names)))),
            Passed::Use(at, name) if !enter => named.extend(names.get(name).map(|of| ((node, at), *of))),
            _ => {}
        };
        let found = self.over(node, names, &mut vec![node], &mut each).map(|(_, found)| found);
        for (child, names) in loaded {
            self.enter(child, &names);
        }
        self.named.extend(named);
        found
    }

    /// The names at the end of the file `node`, which starts with `names`, and what its `mod`s hand on in it. `each` gets the names that each
    /// of these and each `use name;` has. An error when a `mod` may hand anything on: the names that others handed on before it, and, when
    /// it has no attribute to say so, those of the file's own macros from there on. Which macros they are then isn't known.
    fn over(
        &mut self,
        node: Node<'a>,
        mut names: Rc<Names<'a>>,
        within: &mut Vec<Node<'a>>,
        each: &mut dyn FnMut(Passed<'a>, &Rc<Names<'a>>),
    ) -> Result<(Rc<Names<'a>>, Vec<Shared<'a>>), Vec<Shared<'a>>> {
        let scopes = self.scopes(node.0);
        let below = self.below(node);
        let mut found: Vec<Shared<'_>> = Vec::new();
        let mut around: Vec<Around<'_>> = Vec::new();
        for (place, item) in scopes.items.iter().enumerate() {
            step(1);
            match item {
                Scoped::Rules { name, at, sure, .. } => {
                    let of = sure.then_some(Defined { file: node.0, from: at.start, to: at.end });
                    Rc::make_mut(&mut names).insert(name, of);
                }
                Scoped::Use { path, name, .. } => {
                    if let ([own], Some(_)) = (path.names().as_slice(), name) {
                        each(Passed::Use(place, own), &names);
                    }
                }
                Scoped::Hidden { .. } => {}
                Scoped::File { module, end, macro_use, sure } => {
                    each(Passed::File(*module), &names);
                    let files = &below[*module];
                    if !macro_use && !files.iter().any(|(file, _)| self.scopes(file).macro_use) {
                        continue;
                    }
                    let mut handed: Names<'_> = Names::new();
                    let of_files: Option<Vec<_>> = files.iter().map(|file| self.handed(*file, within)).collect();
                    let Some(of_files) = of_files.filter(|of| !of.is_empty()) else {
                        let own = scopes.items.iter().filter(|_| !macro_use).filter_map(|item| {
                            let Scoped::Rules { name, .. } = item else { return None };
                            Some(Shared { name, scope: *end..u32::MAX, of: None })
                        });
                        for one in &mut found {
                            one.of = None;
                        }
                        found.extend(own);
                        return Err(found);
                    };
                    for of_file in of_files {
                        handed.extend(of_file.iter().map(|(name, of)| (*name, of.filter(|_| *sure && files.len() == 1))));
                    }
                    for (name, of) in handed {
                        found.push(Shared { name, scope: *end..u32::MAX, of });
                        Rc::make_mut(&mut names).insert(name, of);
                    }
                }
                Scoped::Open { macro_use, sure, .. } => {
                    around.push(Around { before: Rc::clone(&names), macro_use: *macro_use, sure: *sure, first: found.len() });
                }
                Scoped::Close { end } => {
                    let Some(of) = around.pop() else { continue };
                    if !of.macro_use {
                        found[of.first..].iter_mut().for_each(|one| one.scope.end = one.scope.end.min(*end));
                        names = of.before;
                    } else if !of.sure {
                        let unsure = names.iter().map(|(name, now)| (*name, now.filter(|_| of.before.get(name) == Some(now)))).collect();
                        names = Rc::new(unsure);
                        // After the module, the names that are handed on in it are no longer known.
                        let after: Vec<Shared<'_>> = found[of.first..].iter().filter(|one| one.scope.end > *end).cloned().collect();
                        found[of.first..].iter_mut().for_each(|one| one.scope.end = one.scope.end.min(*end));
                        found.extend(after.into_iter().map(|one| Shared { scope: *end..one.scope.end, of: None, ..one }));
                    }
                }
            }
        }
        Ok((names, found))
    }
}

/// The names before a `!` in `text`, each a macro that may be called there. A scan: what a comment has is among them.
pub(crate) fn called(text: &str) -> impl Iterator<Item = &str> {
    text.match_indices('!').filter_map(|(at, _)| {
        let before = text[..at].trim_end();
        let start = before
            .rfind(|c: char| !(c == '_' || c.is_alphanumeric()))
            .map_or(0, |at| at + before[at..].chars().next().map_or(1, char::len_utf8));
        Some(&before[start..]).filter(|name| !name.is_empty())
    })
}

/// Whether `text` may name `name` by a path, or by a `use`: a scan that may say yes for nothing.
pub(crate) fn may_name_by_path(text: &str, name: &str) -> bool {
    let in_list = |before: &str, after: &str| before.ends_with(['{', ',']) && after.starts_with(['}', ',']);
    let is_named = |at: usize| {
        let (before, after) = (text[..at].trim_end(), text[at + name.len()..].trim_start());
        before.trim_end_matches("r#").trim_end().ends_with("::") || in_list(before, after)
    };
    text.contains("::*") || text.contains("::{") && text.contains('*') || text.match_indices(name).any(|(at, _)| is_named(at))
}

#[cfg(test)]
mod tests {
    use super::called;
    use crate::crate_lints::tests::{found, found_here};
    use crate::{Cache, Config, Lint, Memory, lint_files};
    use std::path::PathBuf;

    const ONE: &str = "macro_rules! m { () => { pub const A: u8 = 01; }; }\n";

    /// Where a `01` is found in `files`.
    fn zeros(files: &[(&str, &str)]) -> Vec<String> {
        found(files, Lint::ZeroPrefixedLiteral)
    }

    /// Each as clippy 1.100.1 has it, by hand (2026-12-30).
    #[test]
    fn a_macro_is_had_after_its_definition_and_in_the_modules_there() {
        let below = format!("{ONE}mod a;\n");
        assert_eq!(zeros(&[("src/lib.rs", &below), ("src/a.rs", "m!();\n")]), ["src/lib.rs:1"]);
        assert_eq!(zeros(&[("src/lib.rs", &below), ("src/a.rs", "mod b;\n"), ("src/a/b.rs", "m!();\n")]), ["src/lib.rs:1"]);
        let handed = [("src/m.rs", ONE), ("src/a.rs", "m!();\n")];
        for lib in ["#[macro_use]\nmod m;\nmod a;\n", "#[macro_use]\nmod m;\nm!();\n", "#[macro_use]\nmod m;\nmod i { m!(); }\n"] {
            assert_eq!(zeros(&[&handed[..], &[("src/lib.rs", lib)]].concat()), ["src/m.rs:1"], "{lib}");
        }
        // These are no crates to rustc, as the name has no macro there, or nothing calls it.
        for lib in ["mod m;\nmod a;\n", "mod a;\n#[macro_use]\nmod m;\n", "mod i { #[macro_use]\n#[path = \"../m.rs\"]\nmod m; }\nmod a;\n"]
        {
            assert_eq!(zeros(&[&handed[..], &[("src/lib.rs", lib)]].concat()), [""; 0], "{lib}");
        }
        let inner = format!("#![macro_use]\n{ONE}");
        assert_eq!(zeros(&[("src/lib.rs", "mod m;\nmod a;\n"), ("src/m.rs", &inner), handed[1]]), ["src/m.rs:2"]);
        let through = [("src/lib.rs", "#[macro_use]\nmod n;\nmod a;\n"), ("src/n.rs", "#[macro_use]\nmod m;\n"), ("src/n/m.rs", ONE)];
        assert_eq!(zeros(&[&through[..], &[handed[1]]].concat()), ["src/n/m.rs:1"]);
    }

    #[test]
    fn the_last_definition_before_a_call_is_its_macro() {
        let other = "macro_rules! m { () => { pub const A: u8 = 1; }; }\n";
        let (a, b) = (("src/a.rs", "m!();\n"), ("src/b.rs", "m!();\n"));
        let lib = format!("{ONE}mod a;\n{other}mod b;\n");
        assert_eq!(zeros(&[("src/lib.rs", &lib), a, b]), ["src/lib.rs:1"]);
        assert_eq!(zeros(&[("src/lib.rs", &format!("{ONE}{other}mod a;\n")), a]), [""; 0]);
        // One in the file itself, or that a module hands on after it (#291).
        assert_eq!(zeros(&[("src/lib.rs", &format!("{ONE}mod a;\n")), ("src/a.rs", &format!("{other}m!();\n"))]), [""; 0]);
        assert_eq!(zeros(&[("src/lib.rs", &format!("{other}#[macro_use]\nmod a;\nm!();\n")), ("src/a.rs", ONE)]), ["src/a.rs:1"]);
        // What a module that ends had is over.
        let inside = format!("{other}mod i {{ {ONE} mod c; }}\nmod a;\n");
        assert_eq!(zeros(&[("src/lib.rs", &inside), ("src/i/c.rs", ""), a]), [""; 0]);
        assert_eq!(zeros(&[("src/lib.rs", &inside), ("src/i/c.rs", "m!();\n"), a]), ["src/lib.rs:2"]);
    }

    /// #291, each as clippy 1.100.1 has it, by hand (2026-12-31): the file of a `mod` may say itself that it hands its macros on.
    #[test]
    fn a_definition_before_a_mod_that_hands_on_another_is_over() {
        let other = "macro_rules! m { () => { pub const A: u8 = 2; }; }\n";
        let inner = format!("#![macro_use]\n{other}");
        let lib = format!("{ONE}mod b;\nm!();\n");
        assert_eq!(zeros(&[("src/lib.rs", &lib), ("src/b.rs", &inner)]), [""; 0]);
        assert_eq!(zeros(&[("src/lib.rs", &lib), ("src/b.rs", &format!("#![cfg_attr(all(), macro_use)]\n{other}"))]), [""; 0]);
        // Nothing is said where a `cfg` decides it, as clippy's answer is the build's, or where a file isn't there.
        let unsure = format!("{ONE}#[cfg(windows)]\nmod b;\nm!();\n");
        assert_eq!(zeros(&[("src/lib.rs", &unsure), ("src/b.rs", &inner)]), [""; 0]);
        assert_eq!(zeros(&[("src/lib.rs", &lib), ("src/b.rs", "#![macro_use]\n#[macro_use]\nmod gone;\n")]), [""; 0]);
        // Through a file below, and in what a macro of the file writes.
        let through = [("src/b.rs", "#![macro_use]\nmod c;\n"), ("src/b/c.rs", &inner)];
        assert_eq!(zeros(&[&through[..], &[("src/lib.rs", &lib)]].concat()), [""; 0]);
        let nested = format!("{ONE}macro_rules! own {{ () => {{ m!(); }}; }}\nmod b;\nown!();\n");
        assert_eq!(zeros(&[("src/lib.rs", &nested), ("src/b.rs", &inner)]), [""; 0]);
        // These have the first one still.
        for (lib, b) in [
            (lib.clone(), other.to_string()),
            (lib.clone(), format!("#[macro_use]\n{other}")),
            (lib, "#![macro_use]\nmacro_rules! n { () => {}; }\n".to_string()),
            (format!("{ONE}m!();\nmod b;\n"), inner.clone()),
            (format!("{ONE}mod i {{ #[path = \"../b.rs\"]\nmod b; }}\nm!();\n"), inner.clone()),
        ] {
            assert_eq!(zeros(&[("src/lib.rs", &lib), ("src/b.rs", &b)]), ["src/lib.rs:1"], "{lib}{b}");
        }
        let again = format!("{other}mod b;\n{ONE}m!();\n");
        assert_eq!(zeros(&[("src/lib.rs", &again), ("src/b.rs", &inner)]), ["src/lib.rs:3"]);
        // The two crates look for `b` in two places, and one has the first definition.
        let twice = [("src/lib.rs", "mod a;\n"), ("src/main.rs", "#[path = \"a.rs\"]\nmod a;\nfn main() {}\n"), ("src/b.rs", &inner)];
        let of_a = format!("{ONE}mod b;\nm!();\n");
        assert_eq!(zeros(&[&twice[..], &[("src/a.rs", &of_a), ("src/a/b.rs", "")]].concat()), ["src/a.rs:1"]);
        // Both places have another one (#322).
        let none = format!("#![macro_use]\n{}", other.replace("pub const A: u8 = 2;", ""));
        assert_eq!(zeros(&[&twice[..], &[("src/a.rs", &of_a), ("src/a/b.rs", &none)]].concat()), [""; 0]);
        let before = format!("{ONE}m!();\nmod b;\n");
        assert_eq!(zeros(&[&twice[..], &[("src/a.rs", &before), ("src/a/b.rs", &none)]].concat()), ["src/a.rs:1"]);
    }

    /// #302: no text has `m!`, as the macro that gets the name writes the `!`.
    #[test]
    fn a_name_that_is_given_to_a_macro_is_the_last_one_too() {
        let other = "macro_rules! m { () => { pub const A: u8 = 2; }; }\n";
        let outer = "macro_rules! outer { ($n:ident) => { $n!(); }; }\n";
        let a = |of_b: &str| format!("{ONE}{of_b}outer!(m);\n");
        let zeros_of = |a: &str, b: &str| zeros(&[("src/lib.rs", &format!("{outer}mod a;\n")), ("src/a.rs", a), ("src/a/b.rs", b)]);
        assert_eq!(zeros_of(&a(""), other), ["src/a.rs:1"]);
        assert_eq!(zeros_of(&a("#[macro_use]\nmod b;\n"), other), [""; 0]);
        assert_eq!(zeros_of(&a("mod b;\n"), &format!("#![macro_use]\n{other}")), [""; 0]);
        assert_eq!(zeros_of(&a("mod b;\n"), other), ["src/a.rs:1"]);
        // The other way round, the finding is where the last one is, and in what that calls.
        assert_eq!(zeros_of(&a("#[macro_use]\nmod b;\n").replace("01", "1"), ONE), ["src/a/b.rs:1"]);
        let calls = format!("{}macro_rules! m {{ () => {{ n!(); }}; }}\n", ONE.replace("! m", "! n"));
        assert_eq!(zeros_of(&a("#[macro_use]\nmod b;\n").replace("01", "1"), &calls), ["src/a/b.rs:1"]);
        // The file's own `outer`.
        let own = |of_b: &str| format!("{outer}{}", a(of_b));
        assert_eq!(zeros(&[("src/lib.rs", &own("#[macro_use]\nmod b;\n")), ("src/b.rs", other)]), [""; 0]);
        assert_eq!(zeros(&[("src/lib.rs", &own("mod b;\n")), ("src/b.rs", other)]), ["src/lib.rs:2"]);
    }

    /// The cache has the answer by what the module hands on.
    #[test]
    fn a_module_that_starts_to_hand_on_a_macro_changes_the_answer() {
        let run = |b: &str, cache: &mut Cache| {
            let files = [("Cargo.toml", "[package]\nname = \"p\"\n"), ("src/lib.rs", &format!("{ONE}mod b;\nm!();\n")), ("src/b.rs", b)];
            let files = files.map(|(path, text)| (PathBuf::from(path), text.as_bytes().to_vec()));
            let report = lint_files(&Memory::new(files), &Config::with_every_preview(), cache, 1);
            report.findings.iter().filter(|(_, f)| f.lint == Lint::ZeroPrefixedLiteral).count()
        };
        let mut cache = Cache::default();
        let other = "macro_rules! m { () => { pub const A: u8 = 2; }; }\n";
        assert_eq!([other, &format!("#![macro_use]\n{other}"), other].map(|b| run(b, &mut cache)), [1, 0, 1]);
    }

    /// The items that a macro writes are of the right one too, for the lints on what a crate exports and for the modules.
    #[test]
    fn what_a_definition_that_is_over_would_write_is_no_item() {
        let m = |of: &str| format!("macro_rules! m {{ () => {{ {of} }}; }}\n");
        let lib = |of: &str| format!("{}pub mod b;\nm!();\n", m(of));
        let manifest = ("Cargo.toml", "[package]\nname = \"p\"\n[lints.clippy]\nexhaustive_enums = \"warn\"\n");
        let enums = |b: &str| found(&[manifest, ("src/lib.rs", &lib("pub enum E { A }")), ("src/b.rs", b)], Lint::ExhaustiveEnums);
        assert_eq!(enums(&m("")), ["src/lib.rs:1"]);
        assert_eq!(enums(&format!("#![macro_use]\n{}", m(""))), [""; 0]);
        // Past the end of each module around the `mod` that has the attribute, and of no other (#322).
        let around = |open: &str, up: &str, close: &str| {
            let lib = format!("{}{open} #[path = \"{up}b.rs\"] pub mod b; {close}\nm!();\n", m("pub enum E { A }"));
            let b = format!("#![macro_use]\n{}", m(""));
            found(&[manifest, ("src/lib.rs", &lib), ("src/b.rs", &b)], Lint::ExhaustiveEnums)
        };
        assert_eq!(around("#[macro_use] pub mod i {", "../", "}"), [""; 0]);
        assert_eq!(around("pub mod i { #![macro_use]", "../", "}"), [""; 0]);
        assert_eq!(around("pub mod i {", "../", "}"), ["src/lib.rs:1"]);
        let two = |outer: &str| around(&format!("{outer} pub mod j {{ #[macro_use] pub mod i {{"), "../../", "} }").len();
        assert_eq!(["#[macro_use]", ""].map(two), [0, 1]);
        // `src/c.rs` is a module only by the first definition: its `allow` is handed down then.
        let files = |b: String| [("src/lib.rs", lib("#[allow(clippy::zero_prefixed_literal)] mod c;")), ("src/b.rs", b)];
        let zeros_of = |b: String| {
            let files = files(b);
            let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
            zeros(&[&files[..], &[("src/c.rs", "pub const C: u8 = 01;\n")]].concat())
        };
        assert_eq!(zeros_of(m("")), [""; 0]);
        assert_eq!(zeros_of(format!("#![macro_use]\n{}", m("mod c;"))), ["src/c.rs:1"]);
    }

    /// Where a build has another macro, none is taken for it.
    #[test]
    fn a_name_that_a_cfg_decides_is_left_alone() {
        let a = ("src/a.rs", "m!();\n");
        for lib in [
            format!("#[cfg(unix)]\n{ONE}mod a;\n"),
            format!("{ONE}#[cfg(windows)]\n{ONE}mod a;\n"),
            format!("{ONE}#[cfg(windows)]\n#[macro_use]\nmod n;\nmod a;\n"),
            format!("{ONE}#[macro_use]\nmod gone;\nmod a;\n"),
            format!("{ONE}#[cfg(windows)]\n#[macro_use]\nmod i {{ {ONE} }}\nmod a;\n"),
        ] {
            assert_eq!(zeros(&[("src/lib.rs", &lib), ("src/n.rs", ONE), a]), [""; 0], "{lib}");
        }
        // Two crates have the file, with two macros of the name.
        let (lib, main) = (format!("{ONE}mod a;\n"), "macro_rules! m { () => {}; }\nmod a;\nfn main() {}\n");
        assert_eq!(zeros(&[("src/lib.rs", &lib), ("src/main.rs", main), a]), [""; 0]);
        assert_eq!(zeros(&[("src/lib.rs", &lib), ("src/main.rs", "fn main() {}\n"), a]), ["src/lib.rs:1"]);
    }

    /// The levels are those of the call, and what a macro of another file calls is had too.
    #[test]
    fn the_levels_are_those_of_the_call() {
        let allowed = ("src/a.rs", "#![allow(clippy::zero_prefixed_literal)]\nm!();\n");
        let lib = format!("{ONE}mod a;\nmod b;\n");
        assert_eq!(zeros(&[("src/lib.rs", &lib), allowed, ("src/b.rs", "")]), [""; 0]);
        assert_eq!(zeros(&[("src/lib.rs", &lib), allowed, ("src/b.rs", "m!();\n")]), ["src/lib.rs:1"]);
        assert_eq!(
            zeros(&[
                ("src/lib.rs", &format!("#![allow(clippy::zero_prefixed_literal)]\n{lib}")),
                ("src/a.rs", "m!();\n"),
                ("src/b.rs", "")
            ]),
            [""; 0]
        );
        let of_tests = format!("{ONE}#[cfg(windows)]\nmod a;\n");
        assert_eq!(found_here(&[("src/lib.rs", &of_tests), ("src/a.rs", "m!();\n")], Lint::ZeroPrefixedLiteral), [""; 0]);
        let nested = "macro_rules! outer { ($($t:tt)*) => { m!(); $($t)* }; }\n";
        let lib = format!("{ONE}{nested}mod a;\n");
        assert_eq!(zeros(&[("src/lib.rs", &lib), ("src/a.rs", "outer!(pub const B: u8 = 02;);\n")]), ["src/a.rs:1", "src/lib.rs:1"]);
        // The file's own macro calls the other one.
        let own = "macro_rules! own { () => { m!(); }; }\nown!();\n";
        assert_eq!(zeros(&[("src/lib.rs", &format!("{ONE}mod a;\n")), ("src/a.rs", own)]), ["src/lib.rs:1"]);
    }

    /// #290: the type of the receiver isn't known in what a macro writes, and the file has a method of the name.
    #[test]
    fn an_expect_of_the_file_s_own_is_none_of_an_option_s() {
        let manifest = "[package]\nname = \"p\"\nedition = \"2024\"\n[lints.clippy]\nexpect_used = \"warn\"\n";
        let id = "macro_rules! id { ($($t:tt)*) => { $($t)* }; }\n";
        let call = |of: &str| format!("pub fn f(p: &{of}) {{ id!(p.expect(\"a\")); }}\n");
        let own = format!("pub struct P;\nimpl P {{ pub fn expect(&self, _s: &str) {{}} }}\n{}", call("P"));
        for (code, lines) in [(own, &[][..]), (call("crate::O"), &[1])] {
            let alone = found(&[("Cargo.toml", manifest), ("src/lib.rs", &format!("{id}{code}"))], Lint::ExpectUsed);
            assert_eq!(alone, lines.iter().map(|line| format!("src/lib.rs:{}", line + 1)).collect::<Vec<_>>());
            let lib = format!("{id}mod a;\n");
            let shared = found(&[("Cargo.toml", manifest), ("src/lib.rs", &lib), ("src/a.rs", &code)], Lint::ExpectUsed);
            assert_eq!(shared, lines.iter().map(|line| format!("src/a.rs:{line}")).collect::<Vec<_>>());
        }
    }

    /// Calls in two files, and one beside the definition, are one finding.
    #[test]
    fn a_definition_has_a_finding_once() {
        let lib = format!("{ONE}mod a;\nmod b;\nm!();\n");
        assert_eq!(zeros(&[("src/lib.rs", &lib), ("src/a.rs", "m!();\n"), ("src/b.rs", "m!();\n")]), ["src/lib.rs:1"]);
    }

    /// A change to a macro's file leaves the callers of its other macros in the cache.
    #[test]
    fn a_caller_is_asked_again_only_for_what_it_calls() {
        let run = |lib: &str, cache: &mut Cache| {
            let files =
                [("Cargo.toml", "[package]\nname = \"p\"\n"), ("src/lib.rs", lib), ("src/a.rs", "m!();\n"), ("src/b.rs", "n!();\n")];
            let files = files.map(|(path, text)| (PathBuf::from(path), text.as_bytes().to_vec()));
            let report = lint_files(&Memory::new(files), &Config::with_every_preview(), cache, 1);
            (report.hits, report.findings.iter().map(|(path, f)| format!("{path}:{}:{}", f.line, f.column)).collect::<Vec<_>>())
        };
        let mut cache = Cache::default();
        let n = "macro_rules! n { () => { const N: u8 = 1; }; }\n";
        assert_eq!(run(&format!("{ONE}{n}mod a;\nmod b;\n"), &mut cache), (0, vec!["src/lib.rs:1:44".to_string()]));
        let changed = n.replace('1', "02");
        let moved = format!("\n{ONE}{changed}mod a;\nmod b;\n");
        assert_eq!(run(&moved, &mut cache), (1, vec!["src/lib.rs:2:44".to_string(), "src/lib.rs:3:40".to_string()]));
    }

    #[test]
    fn modules_that_load_each_other_end() {
        let files = [
            ("src/lib.rs", "#[macro_use]\nmod a;\nm!();\n"),
            ("src/a.rs", "macro_rules! m { () => { pub const A: u8 = 01; }; }\n#[macro_use]\n#[path = \"b.rs\"]\nmod b;\n"),
            ("src/b.rs", "#[macro_use]\n#[path = \"a.rs\"]\nmod a;\n"),
        ];
        assert_eq!(zeros(&files), [""; 0]);
    }

    #[test]
    fn the_names_before_a_bang_are_called() {
        assert_eq!(
            called("a!(b ! [], ü!{}, 1 != 2, !c, crate::d!())").collect::<Vec<_>>(),
            ["a", "b", "ü", "2", "d"].map(|n| if n == "2" { "1" } else { n })
        );
    }
}
