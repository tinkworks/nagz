//! Which of std's macros a call by the name alone may not mean, for each file of a run: a crate's own `macro_rules!` may have
//! the name.
//!
//! The targets of a package may share most of its files, as tests do with a `common` module, so nothing here walks the files of
//! one target after another: each `mod` is followed once, and the names go along it.

use crate::files::Files;
use crate::modtree::{ModTree, Summary, loads, modules_beside};
use crate::syntax::arguments::StdNames;
use crate::targets::targets;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// For each of `files`, the names of std's macros that a call in it may not mean, in any crate that has it: those of a
/// macro of the crate, or of one that its package's library exports. Where no crate is seen to
/// have the file, or the macro's file, those are the package's. `dirs` are the packages that `tree` has.
pub(crate) fn std_names(
    files: &[(PathBuf, usize)],
    summaries: &HashMap<PathBuf, Summary>,
    (dirs, source): (&[PathBuf], &dyn Files),
    tree: &ModTree,
) -> Vec<StdNames> {
    let owns: HashMap<&Path, usize> = dirs.iter().enumerate().map(|(i, d)| (d.as_path(), i)).collect();
    let own = |path: &Path| path.ancestors().skip(1).find_map(|d| owns.get(d).copied());
    let having = |path: &Path| tree.views(path).iter().map(|(package, _)| *package).chain(own(path)).collect::<BTreeSet<usize>>();
    // How many files of each package have a `macro_rules!`.
    let mut rules: HashMap<usize, usize> = HashMap::new();
    for (path, _) in summaries.iter().filter(|(_, s)| s.has_rules) {
        for package in having(path) {
            *rules.entry(package).or_default() += 1;
        }
    }
    let others = |path: &Path| {
        let own_rules = usize::from(summaries.get(path).is_some_and(|s| s.has_rules));
        having(path).iter().any(|package| rules.get(package).is_some_and(|&n| n > own_rules))
    };
    let named = summaries.iter().filter(|(_, s)| !s.macros.is_empty()).map(|(path, _)| path);
    // The packages with such a macro.
    let with_one: BTreeSet<usize> = named.flat_map(|path| having(path)).collect();
    let mut ours: HashMap<usize, Vec<(&Path, &Summary)>> = HashMap::new();
    if !with_one.is_empty() {
        for (path, summary) in summaries {
            if let Some(package) = own(path).filter(|package| with_one.contains(package)) {
                ours.entry(package).or_default().push((path, summary));
            }
        }
    }
    let of_package = |package: usize| {
        let ours = ours.get(&package).map_or(&[][..], Vec::as_slice);
        (package, PackageNames::of(&dirs[package], ours, (summaries, source), tree))
    };
    let known: HashMap<usize, PackageNames<'_>> = with_one.into_iter().map(of_package).collect();
    let of = |path: &Path| -> BTreeSet<&str> {
        if tree.views(path).is_empty() {
            return own(path).and_then(|p| known.get(&p)).map_or_default(|p| &p.any | &p.shared);
        }
        let packages: BTreeSet<usize> = tree.views(path).iter().map(|(package, _)| *package).collect();
        let mut each = Vec::new();
        for package in packages {
            let Some(names) = known.get(&package) else { return BTreeSet::new() };
            each.extend(names.every.get(path).map(|every| every | &names.shared));
        }
        each.into_iter().reduce(|a, b| &a & &b).unwrap_or_default()
    };
    let one = |path: &Path| StdNames {
        open: of(path).into_iter().map(String::from).collect(),
        others: !rules.is_empty() && others(path),
        ..StdNames::default()
    };
    files.iter().map(|(path, _)| one(path)).collect()
}

/// The names of std's macros that a package's files give to their own.
struct PackageNames<'a> {
    /// Those that all of the package has.
    shared: BTreeSet<&'a str>,
    /// Those that any of its crates has.
    any: BTreeSet<&'a str>,
    /// For each file of its crates, those that every crate with the file has.
    every: HashMap<PathBuf, BTreeSet<&'a str>>,
}

impl<'a> PackageNames<'a> {
    /// Of the package in `dir`, whose own files with a summary are `ours`.
    fn of(
        dir: &Path,
        ours: &[(&Path, &'a Summary)],
        (summaries, source): (&'a HashMap<PathBuf, Summary>, &dyn Files),
        tree: &ModTree,
    ) -> PackageNames<'a> {
        let mut unseen = Names::default();
        for (_, summary) in ours.iter().filter(|(path, _)| tree.views(path).is_empty()) {
            unseen.extend(&Names::of(summary));
        }
        unseen.hands_on = ours.iter().any(|(_, s)| hands_on(s));
        let mut shared = unseen.usable();
        let targets = targets(dir, source);
        let graph = Graph::of(targets.iter().map(|t| t.root.as_path()), summaries, source);
        let below = graph.names_below(summaries);
        // A target's root is the node of its place.
        let names: Vec<BTreeSet<&str>> = graph.roots.iter().map(|&root| below[root].usable()).collect();
        for (_, &root) in targets.iter().zip(&graph.roots).filter(|(target, _)| target.lib) {
            let of_library = graph.reached_from(root).into_iter().filter_map(|node| summaries.get(&graph.nodes[node].0));
            shared.extend(of_library.filter(|s| s.macros.exported).flat_map(|s| &s.macros.open).map(String::as_str));
        }
        let any = names.iter().flatten().copied().collect();
        PackageNames { shared, any, every: graph.in_every(names) }
    }
}

/// Whether a `#[macro_use]` on a `mod` of the file hands on the macros of what it loads.
fn hands_on(summary: &Summary) -> bool {
    summary.mods.iter().any(|m| m.macro_use)
}

/// [`StdNames`] of some files together.
#[derive(Clone, Default, PartialEq)]
struct Names<'a> {
    open: BTreeSet<&'a str>,
    by_attribute: BTreeSet<&'a str>,
    /// See [`hands_on`].
    hands_on: bool,
}

impl<'a> Names<'a> {
    fn of(summary: &'a Summary) -> Names<'a> {
        let names = |of: &'a BTreeSet<String>| of.iter().map(String::as_str).collect();
        Names { open: names(&summary.macros.open), by_attribute: names(&summary.macros.by_attribute), hands_on: hands_on(summary) }
    }

    /// Add those of `more`, and say whether any is new.
    fn extend(&mut self, more: &Names<'a>) -> bool {
        let size = |n: &Names<'_>| (n.open.len(), n.by_attribute.len(), n.hands_on);
        let before = size(self);
        self.open.extend(&more.open);
        self.by_attribute.extend(&more.by_attribute);
        self.hands_on |= more.hands_on;
        size(self) != before
    }

    /// Those that a call in another of the files may mean.
    fn usable(&self) -> BTreeSet<&'a str> {
        let handed_on = self.by_attribute.iter().filter(|_| self.hands_on);
        self.open.iter().chain(handed_on).copied().collect()
    }
}

/// The files of a package's crates, each `mod` between them followed once.
struct Graph {
    /// Each file, with whether its modules live beside it.
    nodes: Vec<(PathBuf, bool)>,
    /// What each loads.
    children: Vec<Vec<usize>>,
    /// The node of each root, in the order given.
    roots: Vec<usize>,
}

impl Graph {
    fn of<'r>(roots: impl Iterator<Item = &'r Path>, summaries: &HashMap<PathBuf, Summary>, source: &dyn Files) -> Graph {
        fn node(places: &mut HashMap<(PathBuf, bool), usize>, nodes: &mut Vec<(PathBuf, bool)>, of: (PathBuf, bool)) -> usize {
            *places.entry(of).or_insert_with_key(|of| {
                nodes.push(of.clone());
                nodes.len() - 1
            })
        }
        let (mut places, mut nodes, mut children) = (HashMap::new(), Vec::new(), Vec::new());
        let roots = roots.map(|root| node(&mut places, &mut nodes, (root.to_path_buf(), true))).collect();
        while let Some((file, mod_rs)) = nodes.get(children.len()).cloned() {
            let mut loaded = Vec::new();
            for decl in summaries.get(&file).into_iter().flat_map(|s| &s.mods) {
                if let Some(child) = loads(&file, mod_rs, decl, source) {
                    let beside = modules_beside(decl, &child);
                    loaded.push(node(&mut places, &mut nodes, (child, beside)));
                }
            }
            children.push(loaded);
        }
        Graph { nodes, children, roots }
    }

    /// The nodes that `root` leads to, itself too.
    fn reached_from(&self, root: usize) -> HashSet<usize> {
        let mut seen = HashSet::from([root]);
        let mut todo = vec![root];
        while let Some(node) = todo.pop() {
            todo.extend(self.children[node].iter().copied().filter(|&child| seen.insert(child)));
        }
        seen
    }

    /// For each node, the names of the files that it leads to, its own too. A node is looked at again only when it has a name more,
    /// and std has few.
    fn names_below<'a>(&self, summaries: &'a HashMap<PathBuf, Summary>) -> Vec<Names<'a>> {
        let mut names: Vec<Names<'a>> = self.nodes.iter().map(|(file, _)| summaries.get(file).map_or_default(Names::of)).collect();
        let mut parents = vec![Vec::new(); self.nodes.len()];
        for (node, children) in self.children.iter().enumerate() {
            for &child in children {
                parents[child].push(node);
            }
        }
        let mut todo: Vec<usize> = (0..self.nodes.len()).filter(|&node| names[node] != Names::default()).collect();
        while let Some(node) = todo.pop() {
            let of_node = names[node].clone();
            todo.extend(parents[node].iter().copied().filter(|&parent| names[parent].extend(&of_node)));
        }
        names
    }

    /// For each file, the names that all of the roots that lead to it have; `of_roots` are the roots'. A node is looked at again
    /// only when it has a name less.
    fn in_every(self, of_roots: Vec<BTreeSet<&str>>) -> HashMap<PathBuf, BTreeSet<&str>> {
        fn narrow<'a>(had: &mut Option<BTreeSet<&'a str>>, by: &BTreeSet<&'a str>) -> bool {
            let Some(names) = had else {
                *had = Some(by.clone());
                return true;
            };
            let before = names.len();
            names.retain(|name| by.contains(name));
            names.len() != before
        }
        let mut every: Vec<Option<BTreeSet<&str>>> = vec![None; self.nodes.len()];
        for (&root, names) in self.roots.iter().zip(&of_roots) {
            narrow(&mut every[root], names);
        }
        let mut todo = self.roots;
        while let Some(node) = todo.pop() {
            let Some(names) = every[node].clone() else { continue };
            todo.extend(self.children[node].iter().copied().filter(|&child| narrow(&mut every[child], &names)));
        }
        let mut out: HashMap<PathBuf, Option<BTreeSet<&str>>> = HashMap::new();
        for ((file, _), names) in self.nodes.into_iter().zip(every) {
            if let Some(names) = names {
                narrow(out.entry(file).or_default(), &names);
            }
        }
        out.into_iter().filter_map(|(file, names)| Some((file, names?))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{Graph, PackageNames, hands_on, std_names};
    use crate::files::Files;
    use crate::modtree::{ModTree, Summary, files_below, summarize};
    use crate::targets::targets;
    use crate::work::steps;
    use crate::{Memory, StdNames};
    use std::collections::{BTreeMap, BTreeSet, HashMap};
    use std::path::{Path, PathBuf};

    const PACKAGE: &str = "[package]\nname = \"a\"\nedition = \"2024\"\n";

    fn read(files: &BTreeMap<String, String>) -> (Memory, HashMap<PathBuf, Summary>) {
        let rust = files.iter().filter(|(path, _)| *path != "Cargo.toml");
        let summaries = rust.map(|(path, text)| (PathBuf::from(path), summarize(text))).collect();
        (Memory::new(files.iter().map(|(path, text)| (PathBuf::from(path), text.as_bytes().to_vec()))), summaries)
    }

    /// The names that `files` give to their own, a crate's by a walk of its own.
    fn names_of<'a>(files: impl Iterator<Item = &'a Summary> + Clone, uses: bool) -> BTreeSet<&'a str> {
        let attributed = files.clone().filter(|_| uses).flat_map(|s| &s.macros.by_attribute);
        files.flat_map(|s| &s.macros.open).chain(attributed).map(String::as_str).collect()
    }

    /// `n` tests that share a module of `n` files, one of which has a macro named as std's. Four times as many are four times the
    /// steps, not sixteen (#53).
    #[test]
    fn tests_that_share_their_files_are_not_each_walked() {
        let [small, large] = [20, 80].map(|n| {
            let mut files = BTreeMap::from([("Cargo.toml".to_string(), PACKAGE.to_string())]);
            files.insert("tests/common/mod.rs".into(), (0..n).map(|i| format!("mod m{i};\n")).collect());
            for i in 0..n {
                files.insert(format!("tests/t{i}.rs"), "mod common;\n".into());
                files.insert(format!("tests/common/m{i}.rs"), "#[macro_export]\nmacro_rules! println { () => {} }\n".into());
            }
            let (memory, summaries) = read(&files);
            let tree = ModTree::walk([(Path::new(""), &BTreeSet::new())], &summaries, &memory);
            let all: Vec<(PathBuf, usize)> = summaries.keys().map(|path| (path.clone(), 0)).collect();
            let mut names = Vec::new();
            let taken = steps(|| names = std_names(&all, &summaries, (&[PathBuf::new()], &memory), &tree));
            assert!(names.iter().all(|names: &StdNames| names.open.contains("println")), "{names:?}");
            taken
        });
        assert!(small > 0 && large < small * 6, "{small} steps, then {large}");
    }

    /// Small packages whose files load each other in every way that a number gives, rings too: what a walk of each crate by itself says.
    #[test]
    fn the_names_are_those_of_a_walk_of_each_crate() {
        let mut seed = 53_u64;
        let mut below = |n: u64| {
            // Knuth's MMIX generator, whose high bits are the good ones.
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        let (mut narrowed, mut some) = (0, 0);
        for case in 0..300 {
            let places =
                ["src/lib.rs", "src/main.rs", "tests/t.rs", "tests/u.rs", "src/a.rs", "src/b.rs", "src/c.rs", "src/c/mod.rs", "src/c/a.rs"];
            let mut files = BTreeMap::from([("Cargo.toml".to_string(), PACKAGE.to_string())]);
            for place in places {
                let mut text = String::new();
                for _ in 0..below(4) {
                    let attr = ["", "#[macro_use]\n"][usize::from(below(5) == 0)];
                    let up = if place.starts_with("tests") { "../src/" } else { "" };
                    let to = ["a", "b", "c"][usize::try_from(below(3)).expect("small")];
                    text += &match below(2) {
                        0 => format!("{attr}mod {to};\n"),
                        _ => format!("{attr}#[path = \"{up}{to}.rs\"]\nmod p{to};\n"),
                    };
                }
                if below(2) == 0 {
                    let attr = ["", "#[macro_export]\n"][usize::from(below(4) == 0)];
                    text += &format!(
                        "{attr}macro_rules! {} {{ () => {{}} }}\n",
                        ["println", "vec", "panic"][usize::try_from(below(3)).expect("small")]
                    );
                }
                files.insert(place.to_string(), text);
            }
            let (memory, summaries) = read(&files);
            let tree = ModTree::walk([(Path::new(""), &BTreeSet::new())], &summaries, &memory);
            let ours: Vec<(&Path, &Summary)> = summaries.iter().map(|(path, s)| (path.as_path(), s)).collect();
            let got = PackageNames::of(Path::new(""), &ours, (&summaries, &memory), &tree);

            let unseen = summaries.iter().filter(|(path, _)| tree.views(path).is_empty()).map(|(_, s)| s);
            let mut shared = names_of(unseen, summaries.values().any(hands_on));
            let mut every: HashMap<PathBuf, BTreeSet<&str>> = HashMap::new();
            let mut any = BTreeSet::new();
            for target in targets(Path::new(""), &memory) {
                let crate_s = files_below(&target.root, &summaries, &memory);
                let of = || crate_s.iter().filter_map(|file| summaries.get(file));
                let names = names_of(of(), of().any(hands_on));
                if target.lib {
                    shared.extend(names_of(of().filter(|s| s.macros.exported), false));
                }
                any.extend(&names);
                for file in crate_s {
                    let had = every.entry(file).or_insert_with(|| names.clone());
                    narrowed += usize::from(!had.is_subset(&names));
                    had.retain(|name| names.contains(name));
                }
            }
            some += usize::from(!any.is_empty());
            assert_eq!((got.shared, got.any, got.every), (shared, any, every), "case {case}: {files:#?}");
        }
        assert!(narrowed > 50 && some > 200, "{narrowed} files that crates with other names share, {some} packages with a name");
    }

    #[test]
    fn a_ring_of_modules_is_followed_once() {
        let files =
            [("src/lib.rs", "mod a;\n"), ("src/a.rs", "#[path = \"b.rs\"]\nmod b;\n"), ("src/b.rs", "#[path = \"a.rs\"]\nmod a;\n")];
        let (memory, summaries) = read(&files.map(|(path, text)| (path.to_string(), text.to_string())).into());
        let files: &dyn Files = &memory;
        let graph = Graph::of([Path::new("src/lib.rs")].into_iter(), &summaries, files);
        assert_eq!(graph.children, [vec![1], vec![2], vec![3], vec![2]], "{:?}", graph.nodes);
    }
}
