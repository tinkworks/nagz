//! The files that a build script's modules load: `build.rs` writes `#[path = ".."] mod x;` for each file of a directory, and a
//! module has `include!(concat!(env!("OUT_DIR"), "/cases.rs"))`.
//!
//! nagz runs no build script and reads nothing that one wrote, so no crate is seen to load such a file. This guesses which module
//! does, so that the file gets the levels and the `cfg(test)` above that `include!`. Only a file that nothing else is seen to load is
//! guessed for, in the package that has the `include!`. The first of these that there is says by which `include!` it is loaded:
//!
//! 1. the file is below the directory where the modules of the module with the `include!` live, `src/tests/cases/` for one in the
//!    `mod cases { .. }` of `src/tests.rs`: the nearest such directory counts;
//! 2. the build script names the file or a directory above it in a string: each `include!` of the package may load it then.
//!
//! A directory that holds the root of a target, as `src/` and `tests/` do, says nothing: any file may be there. A build script is
//! read as far as its root file goes, by its tokens.
//!
//! The guess can be wrong. It gives a file levels, and never makes it one of the crate's: a lint of a whole crate doesn't see it
//! there, and a `mod` with no file in it is no error.

use crate::cfg;
use crate::files::{Files, lexical};
use crate::modtree::{MOST_VIEWS, ModTree, Summary, View, may_load, module_dir};
use crate::targets::{Builds, targets};
use ra_ap_rustc_lexer::{FrontmatterAllowed, LiteralKind, TokenKind, tokenize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// What is guessed of the files that no crate is seen to load.
#[derive(Default)]
pub(crate) struct Guessed {
    /// How the files are had, those that one of them loads by a `mod` included.
    tree: ModTree,
    /// The directories, or files, that say so, each with the files that have the `include!`s.
    dirs: Vec<(PathBuf, BTreeSet<PathBuf>)>,
    /// For each file, the place in `dirs` of what says so: of the file that loads it when that is what is known.
    by: HashMap<PathBuf, usize>,
}

impl Guessed {
    /// As [`ModTree::views`]: none when nothing is guessed of `file`.
    pub(crate) fn views(&self, file: &Path) -> &[(usize, View)] {
        self.tree.views(file)
    }

    /// The directories with files among `linted`, by their paths: the files whose `include!` may load those, and how many there are.
    pub(crate) fn dirs(&self, linted: &[&PathBuf]) -> BTreeMap<&PathBuf, (&BTreeSet<PathBuf>, usize)> {
        let mut dirs = BTreeMap::new();
        for at in linted.iter().filter(|file| !self.views(file).is_empty()).filter_map(|file| self.by.get(*file)) {
            let (dir, by) = &self.dirs[*at];
            dirs.entry(dir).or_insert((by, 0)).1 += 1;
        }
        dirs
    }
}

/// An `include!` of what a build script wrote, in a file that a package's crate has.
struct Include<'a> {
    file: &'a Path,
    /// How a file that it loads is had, in one way that a crate has `file`.
    view: View,
}

/// The `include!`s of a package, and where its files are.
#[derive(Default)]
struct Package<'a> {
    includes: Vec<Include<'a>>,
    /// The places in `includes` of those whose modules live in a directory.
    dirs: HashMap<PathBuf, BTreeSet<usize>>,
}

/// Guess for the files `read` of the packages in `dirs`. Those of `idle` are linted by no crate.
pub(crate) fn guess(
    dirs: &[PathBuf],
    read: &[(PathBuf, usize)],
    idle: &HashSet<PathBuf>,
    (tree, summaries): (&ModTree, &HashMap<PathBuf, Summary>),
    files: &dyn Files,
) -> Guessed {
    let mut packages: BTreeMap<usize, Package<'_>> = BTreeMap::new();
    // In the files' order: how a file is had is part of its key in the cache.
    let including: BTreeMap<&PathBuf, &Summary> = summaries.iter().filter(|(_, s)| !s.made.is_empty()).collect();
    for (file, summary) in including {
        for (package, view) in tree.views(file) {
            for decl in &summary.made {
                let of = packages.entry(*package).or_default();
                let at = of.includes.len();
                of.dirs.entry(module_dir(file, view.mod_rs, decl, files)).or_default().insert(at);
                of.includes.push(Include { file, view: view.of_included(summary, decl) });
            }
        }
    }
    if packages.is_empty() {
        return Guessed::default();
    }
    let seen = tree.reached(summaries, files);
    let alone: Vec<&PathBuf> = read.iter().map(|(path, _)| path).filter(|p| !seen.contains(*p) && !idle.contains(*p)).collect();
    // One that another of them declares has what that one hands down.
    let own_mods = |file: &&PathBuf| summaries.get(*file).into_iter().flat_map(|s| s.mods.iter().chain(&s.in_macros));
    let declared: HashSet<PathBuf> =
        alone.iter().flat_map(|file| own_mods(file).flat_map(|decl| may_load(file, true, decl, files))).map(|(child, _)| child).collect();
    let places: HashMap<&Path, usize> = dirs.iter().enumerate().map(|(at, dir)| (dir.as_path(), at)).collect();
    let mut starts: BTreeMap<usize, Vec<&PathBuf>> = BTreeMap::new();
    for file in alone.iter().filter(|file| !declared.contains(**file)) {
        let package = file.ancestors().skip(1).find_map(|dir| places.get(dir));
        if let Some(package) = package.filter(|p| packages.contains_key(p)) {
            starts.entry(*package).or_default().push(file);
        }
    }
    let mut out = Guessed::default();
    for (at, starts) in starts {
        let (dir, package) = (&dirs[at], &packages[&at]);
        let Script { named, roots } = script(dir, files);
        // Without a build script there is no `OUT_DIR`.
        let Some(named) = named else { continue };
        // The files that each directory says something of, so that it is asked once.
        let mut below: BTreeMap<&Path, Vec<&PathBuf>> = BTreeMap::new();
        for start in starts {
            let above = || start.ancestors().skip(1).take_while(|d| *d != dir && !roots.contains(*d));
            let near = above().find(|d| package.dirs.contains_key(*d));
            let by_name = || std::iter::once(start.as_path()).chain(above()).find(|d| named.contains(*d));
            if let Some(of) = near.or_else(by_name) {
                below.entry(of).or_default().push(start);
            }
        }
        for (of, starts) in below {
            let near = package.dirs.get(of).map(|places| places.iter().map(|&i| &package.includes[i]).collect::<Vec<_>>());
            let includes = near.unwrap_or_else(|| package.includes.iter().collect());
            let views: HashSet<&View> = includes.iter().map(|i| &i.view).collect();
            if views.len() > MOST_VIEWS {
                continue;
            }
            let mut views: Vec<(usize, View)> = Vec::new();
            for Include { view, .. } in &includes {
                if !views.iter().any(|(_, v)| v == view) {
                    views.push((at, view.clone()));
                }
            }
            let place = out.dirs.len();
            out.dirs.push((of.to_path_buf(), includes.iter().map(|i| i.file.to_path_buf()).collect()));
            for start in starts {
                for file in out.tree.guess(start, &views, tree, (summaries, files)) {
                    out.by.entry(file).or_insert(place);
                }
            }
        }
    }
    out.tree.forget_cut();
    out
}

/// What a package's build script says of its files.
#[derive(Default, PartialEq, Eq)]
pub(crate) struct Script {
    /// The files and directories that it names; `None` when the package has none.
    named: Option<BTreeSet<PathBuf>>,
    /// The directories above the roots of the package's targets.
    roots: BTreeSet<PathBuf>,
}

impl Script {
    /// Whether there is a build script.
    pub(crate) fn has_one(&self) -> bool {
        self.named.is_some()
    }
}

/// [`Script`] of the package in `dir`.
pub(crate) fn script(dir: &Path, files: &dyn Files) -> Script {
    let mut out = Script::default();
    for target in targets(dir, files) {
        out.roots.extend(target.root.ancestors().skip(1).take_while(|d| d.starts_with(dir)).map(Path::to_path_buf));
        if target.builds == Builds::Script {
            let paths = files.text(&target.root).map_or_default(|text| paths_in(&text));
            out.named.get_or_insert_default().extend(paths.into_iter().map(|path| lexical(&dir.join(path))));
        }
    }
    out
}

/// The paths that the strings in a build script's `text` may name, from its package's directory: `src/cases` for `"src/cases"`,
/// `"cargo:rerun-if-changed=src/cases"`, `"{root}/src/cases/*.rs"` and `.join("src").join("cases")`.
fn paths_in(text: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut at = 0;
    // The last string and the code after it, as far as that may lead to a `.join(`.
    let mut last: Option<(PathBuf, String)> = None;
    for token in tokenize(text, FrontmatterAllowed::No) {
        let from = at;
        at += usize::try_from(token.len).unwrap_or(0);
        let word = text.get(from..at).unwrap_or_default();
        match token.kind {
            TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. } => {}
            TokenKind::Literal { kind: LiteralKind::Str { .. } | LiteralKind::RawStr { .. }, .. } => {
                let Some(path) = cfg::string(word).as_deref().and_then(path_in) else {
                    out.extend(last.take().map(|(path, _)| path));
                    continue;
                };
                let joined = match last.take() {
                    Some((before, between)) if between.trim_start_matches(')') == ".join(" => before.join(path),
                    Some((before, _)) => {
                        out.push(before);
                        path
                    }
                    None => path,
                };
                last = Some((joined, String::new()));
            }
            _ => match &mut last {
                Some((_, between)) if between.len() < 16 => between.push_str(word),
                _ => out.extend(last.take().map(|(path, _)| path)),
            },
        }
    }
    out.extend(last.map(|(path, _)| path));
    out
}

/// The path that a string's `value` may name, up to its first pattern. None for one that leads out of the package.
fn path_in(value: &str) -> Option<PathBuf> {
    let value = value.rsplit('=').next()?;
    // What `{}` or `{root}` stands for is the package's directory, if it is any.
    let value = if value.starts_with('{') { value.split_once('}')?.1 } else { value };
    let parts = value.split(['/', '\\']).filter(|part| !part.is_empty() && *part != ".");
    let path: PathBuf = parts.take_while(|part| !part.contains(['*', '?', '[', '{'])).collect();
    (!path.as_os_str().is_empty() && !path.iter().any(|part| part == "..")).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_script_names_paths_in_its_strings() {
        let of = |text: &str| paths_in(text).iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>();
        for text in [
            "read_dir(\"src/tests/cases\")",
            "read_dir(r\"./src/tests/cases/\")",
            "println!(\"cargo:rerun-if-changed=src/tests/cases\")",
            "glob(\"src/tests/cases/*.rs\")",
            "format!(\"{root}/src/tests/cases/{}.rs\", x)",
            "concat!(env!(root), \"/src/tests/cases\")",
            "a.join(\"src\").join(\"tests\") // where\n .join(\"cases\")",
            "Path::new(\"src\").join(\"tests/cases\")",
        ] {
            assert_eq!(of(text), ["src/tests/cases"], "{text}");
        }
        assert_eq!(of("f(\"a\", \"b\"); // \"c\""), ["a", "b"]);
        assert_eq!(of("f(\"a\").join(x).join(\"b\")"), ["a", "b"]);
        assert_eq!(of("f(\"../a\", \"\", \"/\", \"{}\", \"*.rs\", \"x=\")"), [""; 0]);
    }
}
