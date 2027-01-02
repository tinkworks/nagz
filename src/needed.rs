//! What a listing of a tree leaves out and a crate needs.
//!
//! [`Files::paths`] has no symbolic link and nothing in `target/`, `vendor/`, `node_modules/` or a hidden directory: such a
//! directory may hold a hundred thousand files that are none of the workspace's. Cargo and rustc know no such rule. So
//! each place where they look is asked for by its path, and nothing else in there is listed:
//!
//! - a member of the workspace, which a pattern in `members` or a path dependency names, wherever it is;
//! - a link with a Rust file's name, and a package's `tests` and the like when that is a link or `tests/vendor/main.rs`;
//! - the file of a `mod`, a `#[path]` or a target, which [`crate::tree`] asks for as it finds them.
//!
//! The other way round, a listing has the crates that `cargo vendor` wrote to a directory of another name, `third_party/`. Cargo
//! puts a `.cargo-checksum.json` in each and takes none without one, so a package with that file is left out, unless it is a
//! member or what nagz was asked to lint.
//!
//! A file that is here only because of its name is linted when a crate has it, and forgotten otherwise.

use crate::Config;
use crate::builds::Features;
use crate::conf::{self, Outside, Place};
use crate::files::{Files, Listing, SKIPPED, named, named_in, skipped};
use crate::krate::Cut;
use crate::manifest::{self, path_dependencies};
use crate::modtree::inside;
use crate::units::Units;
use std::collections::{BTreeSet, HashSet};
use std::ops::Bound;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use toml::{Table, Value};

/// The packages that `cargo --workspace` checks from the root of a tree.
#[derive(Debug, Default)]
pub(crate) struct Members {
    /// The root has no manifest, or a broken one: any package may be one that counts.
    pub(crate) any: bool,
    dirs: BTreeSet<PathBuf>,
    /// The entries of `members`, from the root.
    patterns: Vec<PathBuf>,
    excluded: Vec<PathBuf>,
    /// The manifests that name a package which cargo refuses as a member, and why: it fails then.
    pub(crate) wrong: Vec<(PathBuf, String)>,
}

/// The texts in the list `key` of the `[workspace]` in `doc`, as paths from `root`.
pub(crate) fn listed(doc: &Table, key: &str, root: &Path) -> Vec<PathBuf> {
    let list = doc.get("workspace").and_then(|w| w.get(key)).and_then(Value::as_array);
    list.into_iter().flatten().filter_map(Value::as_str).map(|p| named_in(root, p)).collect()
}

fn is_pattern(part: Component<'_>) -> bool {
    part.as_os_str().to_string_lossy().contains(['*', '?', '['])
}

/// Whether the name `text` matches `pattern`, with its `*`, `?` and `[a-z]`.
fn matches(pattern: &[char], text: &[char]) -> bool {
    match (pattern, text) {
        ([], []) => true,
        (['*', rest @ ..], _) => matches(rest, text) || (!text.is_empty() && matches(pattern, &text[1..])),
        (['?', rest @ ..], [_, more @ ..]) => matches(rest, more),
        (['[', class @ ..], [c, more @ ..]) => {
            let (not, class) = if let ['!', class @ ..] = class { (true, class) } else { (false, class) };
            let Some(end) = class.iter().skip(1).position(|&c| c == ']').map(|i| i + 1) else { return false };
            let (mut set, mut found) = (&class[..end], false);
            while let [first, more @ ..] = set {
                (set, found) = match more {
                    ['-', last, more @ ..] => (more, found || (first <= c && c <= last)),
                    _ => (more, found || first == c),
                };
            }
            found != not && matches(&class[end + 1..], more)
        }
        ([p, rest @ ..], [c, more @ ..]) => p == c && matches(rest, more),
        _ => false,
    }
}

/// [`matches`] for a package's name.
pub(crate) fn fits(pattern: &str, name: &str) -> bool {
    let chars = |text: &str| text.chars().collect::<Vec<char>>();
    matches(&chars(pattern), &chars(name))
}

/// The directories that `pattern` names, as cargo's glob finds them. A `**` isn't followed into a directory that a listing
/// leaves out or a link.
pub(crate) fn expand(pattern: &Path, root: &Path, files: &dyn Files) -> Vec<PathBuf> {
    let chars = |s: &std::ffi::OsStr| s.to_string_lossy().chars().collect::<Vec<char>>();
    let mut dirs = vec![root.to_path_buf()];
    let links: HashSet<&PathBuf> = files.links().iter().collect();
    for part in pattern.strip_prefix(root).unwrap_or(pattern).components() {
        if part.as_os_str() == "**" {
            let mut at = 0;
            while let Some(dir) = dirs.get(at).cloned() {
                let into = files.dirs_in(&dir).into_iter().filter(|d| !links.contains(d) && !d.file_name().is_some_and(skipped));
                dirs.extend(into);
                at += 1;
            }
        } else if is_pattern(part) {
            let wanted = chars(part.as_os_str());
            let fits = |d: &PathBuf| d.file_name().is_some_and(|name| matches(&wanted, &chars(name)));
            dirs = dirs.iter().flat_map(|dir| files.dirs_in(dir)).filter(fits).collect();
        } else {
            // What isn't there matches nothing.
            dirs = dirs
                .iter()
                .map(|dir| dir.join(part))
                .filter(|dir| dir.parent().is_some_and(|up| files.dirs_in(up).contains(dir)))
                .collect();
        }
    }
    dirs
}

/// The directories that the path dependencies of `doc`, the manifest in `dir`, name, each with `dir`. `of_root` is the
/// manifest in `root`.
pub(crate) fn dependencies(doc: &Table, dir: &Path, of_root: &Table, root: &Path) -> Vec<(PathBuf, PathBuf)> {
    let from = |of_root: bool| if of_root { root } else { dir };
    path_dependencies(doc, of_root).into_iter().map(|(p, of_root)| (named_in(from(of_root), p), dir.to_path_buf())).collect()
}

/// Whether the manifest `doc` in `root` is a workspace's that may have the package in `dir` for a member.
pub(crate) fn may_have_member(doc: &Table, root: &Path, dir: &Path) -> bool {
    let [patterns, excluded] = ["members", "exclude"].map(|key| listed(doc, key, root));
    doc.contains_key("workspace") && !Members { patterns, excluded, ..Members::default() }.excludes(dir)
}

impl Members {
    fn find(files: &dyn Files) -> Members {
        let root = files.root();
        let doc = files.text(&root.join("Cargo.toml")).and_then(|text| manifest::manifest(&text).ok());
        let Some(doc) = doc else { return Members { any: true, ..Members::default() } };
        let mut out = Members { dirs: BTreeSet::from([root.to_path_buf()]), ..Members::default() };
        if !doc.contains_key("workspace") {
            return out;
        }
        out.patterns = listed(&doc, "members", root);
        out.excluded = listed(&doc, "exclude", root);
        let mut todo: Vec<(PathBuf, PathBuf)> = Vec::new();
        for pattern in &out.patterns {
            if pattern.components().any(is_pattern) {
                // Cargo takes every directory that a pattern matches as a member, and fails on one with no manifest.
                todo.extend(expand(pattern, root, files).into_iter().map(|dir| (dir, root.to_path_buf())));
            } else {
                todo.push((pattern.clone(), root.to_path_buf()));
            }
        }
        todo.extend(dependencies(&doc, root, &doc, root));
        while let Some((dir, from)) = todo.pop() {
            if !inside(root, &dir) || out.excludes(&dir) || out.dirs.contains(&dir) {
                continue;
            }
            let manifest = dir.join("Cargo.toml");
            let shown = dir.strip_prefix(root).unwrap_or(&dir).display().to_string();
            let there = files.has(&manifest);
            let found = files.text(&manifest).map_or_default(|text| manifest::table(&text));
            if found.contains_key("workspace") {
                let why = format!("it has a workspace's root as a member, `{shown}`");
                out.wrong.push((from.join("Cargo.toml"), why));
                continue;
            }
            if !there {
                out.wrong.push((from.join("Cargo.toml"), format!("it names the package in `{shown}`, and the tree has none there")));
            }
            todo.extend(dependencies(&found, &dir, &doc, root));
            out.dirs.insert(dir);
        }
        out
    }

    /// Whether cargo leaves the package in `dir` out of the workspace because of `exclude`.
    pub(crate) fn excludes(&self, dir: &Path) -> bool {
        self.excluded.iter().any(|e| dir.starts_with(e)) && !self.patterns.iter().any(|m| dir.starts_with(m))
    }

    /// Whether cargo checks the package in `dir`.
    pub(crate) fn has(&self, dir: &Path) -> bool {
        self.any || self.dirs.contains(dir)
    }

    /// The directories of the packages that are known, and the root's.
    pub(crate) fn dirs(&self) -> &BTreeSet<PathBuf> {
        &self.dirs
    }

    /// The directory of the package that `cargo metadata` has first: that of the first entry of `members` with one, or the root's.
    pub(crate) fn first(&self, files: &dyn Files) -> Option<PathBuf> {
        let root = files.root();
        let named = self.patterns.iter().find_map(|pattern| {
            let dirs = if pattern.components().any(is_pattern) { expand(pattern, root, files) } else { vec![pattern.clone()] };
            dirs.into_iter().find(|dir| self.dirs.contains(dir))
        });
        named.or_else(|| self.dirs.contains(root).then(|| root.to_path_buf()))
    }

    /// Whether `dir`, which couldn't be listed, may be a member or hold one.
    pub(crate) fn may_be_in(&self, dir: &Path) -> bool {
        let fits = |pattern: &Path| {
            let mut dir = dir.components();
            for part in pattern.components() {
                match dir.next() {
                    Some(_) if part.as_os_str() == "**" => return true,
                    Some(at) if at == part || is_pattern(part) => {}
                    Some(_) => return false,
                    None => return true,
                }
            }
            dir.next().is_none()
        };
        any_in(&self.dirs, dir) || self.patterns.iter().any(|p| fits(p))
    }
}

/// Whether one of `paths` is `dir` or in it. What is in a directory follows it, so this looks at one.
pub(crate) fn any_in(paths: &BTreeSet<PathBuf>, dir: &Path) -> bool {
    crate::work::step(1);
    paths.range::<Path, _>((Bound::Included(dir), Bound::Unbounded)).next().is_some_and(|p| p.starts_with(dir))
}

/// The files of a tree with those that a listing leaves out and a crate may need.
pub(crate) struct Whole<'f> {
    pub(crate) source: &'f dyn Files,
    paths: Vec<PathBuf>,
    set: HashSet<PathBuf>,
    unlisted: Vec<PathBuf>,
    /// Those of `paths` that count only when a crate has them.
    optional: HashSet<PathBuf>,
    /// The members and the places of targets that are links out of the tree or to nothing: cargo reads them, nagz can't.
    pub(crate) outside: BTreeSet<PathBuf>,
    pub(crate) members: Members,
    /// The packages that `cargo vendor` wrote, whose files aren't in `paths`.
    vendored: HashSet<PathBuf>,
    /// [`Config::conf_dir`](crate::Config::conf_dir).
    conf_dir: Option<PathBuf>,
    /// [`Config::cargo_home`](crate::Config::cargo_home).
    pub(crate) cargo_home: Option<PathBuf>,
    /// [`Config::environment`](crate::Config::environment).
    pub(crate) environment: Features,
    /// What a run with flags of cargo's compiles; `None` for the run that nagz takes when it is told none.
    pub(crate) units: Option<Units>,
    /// The clippy configuration outside of the tree, once a package asked for it.
    conf_outside: OnceLock<Option<Outside>>,
    /// What the run leaves out of its crates.
    pub(crate) cut: Cut,
}

/// The packages of `source` that `cargo vendor` wrote and that aren't members.
fn vendored(source: &dyn Files, members: &Members) -> HashSet<PathBuf> {
    let root = source.root();
    let packages = source.paths().iter().filter(|p| p.ends_with("Cargo.toml")).filter_map(|p| p.parent());
    // In a root with no manifest, the packages directly in it are what was asked for: `nagz third_party`.
    let asked = |dir: &Path| dir == root || (members.any && dir.parent() == Some(root));
    let others = packages.filter(|dir| !asked(dir) && !members.dirs.contains(*dir));
    others.filter(|dir| source.has(&dir.join(".cargo-checksum.json"))).map(Path::to_path_buf).collect()
}

impl<'f> Whole<'f> {
    pub(crate) fn new(source: &'f dyn Files) -> Whole<'f> {
        let members = Members::find(source);
        let vendored = vendored(source, &members);
        // A member in one is listed by itself below, as one in a `vendor/` is.
        let of_a_dependency = |path: &Path| !vendored.is_empty() && path.ancestors().skip(1).any(|dir| vendored.contains(dir));
        let keep = |paths: &[PathBuf]| paths.iter().filter(|p| !of_a_dependency(p)).cloned().collect::<Vec<PathBuf>>();
        let (paths, own_links) = (keep(source.paths()), keep(source.links()));
        let mut whole = Whole {
            source,
            set: paths.iter().cloned().collect(),
            paths,
            unlisted: source.unlisted().to_vec(),
            optional: HashSet::new(),
            outside: BTreeSet::new(),
            members,
            vendored,
            conf_dir: None,
            cargo_home: None,
            environment: Features::new(),
            units: None,
            conf_outside: OnceLock::new(),
            cut: Cut::default(),
        };
        let mut links: HashSet<PathBuf> = HashSet::new();
        whole.link(&own_links, &mut links);
        let left_out: Vec<PathBuf> = whole.members.dirs.iter().filter(|d| !whole.lists(&d.join("Cargo.toml"))).cloned().collect();
        for dir in left_out {
            let Listing { paths, links: more, unlisted, outside } = source.below(&dir);
            for path in paths {
                whole.add(path, false);
            }
            whole.link(&more, &mut links);
            whole.unlisted.extend(unlisted);
            whole.outside.extend(outside);
        }
        let packages: Vec<PathBuf> =
            whole.paths.iter().filter(|p| p.ends_with("Cargo.toml")).filter_map(|p| p.parent()).map(Path::to_path_buf).collect();
        for package in packages {
            for place in ["src/bin", "tests", "benches", "examples"] {
                let dir = package.join(place);
                if dir.ancestors().take_while(|d| *d != package).any(|d| links.contains(d)) {
                    let Listing { paths, outside, .. } = source.below(&dir);
                    for path in paths {
                        whole.add(path, true);
                    }
                    if !outside.is_empty() {
                        // Nothing in it can be read.
                        whole.outside.extend(outside);
                        continue;
                    }
                }
                for name in SKIPPED {
                    let main = dir.join(name).join("main.rs");
                    // Cargo takes one that is a file: no link to nothing.
                    if source.has(&main) && source.read(&main).is_some() {
                        whole.add(main, true);
                    }
                }
            }
        }
        whole.paths.sort();
        whole
    }

    /// The tree of `source` in a run with the configuration `base`, which says what of the environment counts.
    pub(crate) fn of_run(source: &'f dyn Files, base: &Config) -> Whole<'f> {
        Whole {
            conf_dir: base.conf_dir.clone(),
            cargo_home: base.cargo_home.clone(),
            environment: base.environment.clone(),
            ..Whole::new(source)
        }
    }

    /// Where the configuration is that clippy reads for the package in `dir`.
    pub(crate) fn clippy_toml(&self, dir: &Path) -> Option<Place> {
        let from_outside = self.conf_dir.as_deref().filter(|dir| dir.is_absolute());
        let in_tree = || {
            let from = self.conf_dir.as_ref().map(|dir| self.root().join(dir));
            conf::in_tree(self, from.as_deref().unwrap_or(dir))
        };
        let outside = || {
            let found = self.conf_outside.get_or_init(|| self.source.clippy_toml_outside(from_outside)).as_ref();
            found.map(|o| Place { path: o.path.clone(), other: o.other.clone() })
        };
        if from_outside.is_some() { outside() } else { in_tree().or_else(outside) }
    }

    /// The text of the configuration `path`, which [`Whole::clippy_toml`] gave.
    pub(crate) fn clippy_text(&self, path: &Path) -> Option<String> {
        match self.conf_outside.get() {
            Some(Some(outside)) if outside.path == path => outside.text.clone(),
            _ => self.text(path),
        }
    }

    fn add(&mut self, path: PathBuf, optional: bool) {
        if self.set.insert(path.clone()) {
            if optional {
                self.optional.insert(path.clone());
            }
            self.paths.push(path);
        }
    }

    /// Add `found`, the links of a listing: those with the name of a file.
    fn link(&mut self, found: &[PathBuf], links: &mut HashSet<PathBuf>) {
        for link in found {
            if named(link) && self.source.has(link) {
                self.add(link.clone(), link.extension().is_some_and(|e| e == "rs"));
            }
            links.insert(link.clone());
        }
    }

    /// Whether `path` is one of [`Files::paths`]: a manifest that isn't makes no package.
    pub(crate) fn lists(&self, path: &Path) -> bool {
        self.set.contains(path)
    }

    /// Whether `path` counts only when a crate has it.
    pub(crate) fn is_optional(&self, path: &Path) -> bool {
        self.optional.contains(path)
    }
}

impl Files for Whole<'_> {
    fn root(&self) -> &Path {
        self.source.root()
    }
    fn paths(&self) -> &[PathBuf] {
        &self.paths
    }
    fn has(&self, path: &Path) -> bool {
        self.set.contains(path) || self.source.has(path)
    }
    fn unlisted(&self) -> &[PathBuf] {
        &self.unlisted
    }
    fn links(&self) -> &[PathBuf] {
        self.source.links()
    }
    fn real(&self, path: &Path) -> PathBuf {
        self.source.real(path)
    }
    fn dirs_in(&self, dir: &Path) -> Vec<PathBuf> {
        self.source.dirs_in(dir)
    }
    fn below(&self, dir: &Path) -> Listing {
        self.source.below(dir)
    }
    fn omits(&self, dir: &Path) -> bool {
        self.source.omits(dir)
    }
    fn units(&self) -> Option<&Units> {
        self.units.as_ref()
    }
    fn cargo_configs_outside(&self) -> Vec<Option<String>> {
        self.source.cargo_configs_outside()
    }
    fn in_a_workspace_above(&self) -> bool {
        self.source.in_a_workspace_above()
    }
    fn left_out(&self, dir: &Path) -> bool {
        // A member in a vendored package is listed.
        let nearest = dir.ancestors().find(|d| self.vendored.contains(*d) || self.members.dirs.contains(*d));
        nearest.is_some_and(|d| self.vendored.contains(d))
    }
    fn size(&self, path: &Path) -> Option<u64> {
        self.source.size(path)
    }
    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        self.source.read(path)
    }
    fn link_to(&self, path: &Path) -> Option<PathBuf> {
        self.source.link_to(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Memory;

    #[test]
    fn a_pattern_matches_a_name() {
        let chars = |s: &str| s.chars().collect::<Vec<char>>();
        for (pattern, yes, no) in [
            ("*", "a", "\0"),
            ("a*", "abc", "ca"),
            ("*-sys", "z-sys", "z-sy"),
            ("a?c", "abc", "ac"),
            ("[a-c]x", "bx", "dx"),
            ("[!a]x", "bx", "ax"),
            ("[]a]", "]", "b"),
        ] {
            assert!(matches(&chars(pattern), &chars(yes)), "{pattern} {yes}");
            assert!(no == "\0" || !matches(&chars(pattern), &chars(no)), "{pattern} {no}");
        }
    }

    /// As `cargo metadata --no-deps` 1.100.1 has them (2026-12-20).
    #[test]
    fn the_members_are_those_of_cargo() {
        let package = |more: &str| format!("[package]\nname = \"x\"\n{more}");
        let files = [
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"a\", \"crates/*\", \"off/on\"]\nexclude = [\"off\", \"crates/no\"]\n\
                 [workspace.dependencies]\nshared = { path = \"vendor/shared\" }\n"
                    .to_string(),
            ),
            ("a/Cargo.toml", package("[dependencies]\nb = { path = \"../b\" }\nshared.workspace = true\n")),
            ("b/Cargo.toml", package("[target.'cfg(unix)'.build-dependencies]\nc = { path = \"deep/c\" }\n")),
            ("b/deep/c/Cargo.toml", package("[dependencies]\no = { path = \"../../../off/o\" }\n")),
            ("crates/d/Cargo.toml", package("")),
            ("crates/no/Cargo.toml", package("")),
            ("off/on/Cargo.toml", package("")),
            ("off/o/Cargo.toml", package("")),
            ("w/Cargo.toml", package("[workspace]\n")),
            ("vendor/shared/Cargo.toml", package("")),
            ("vendor/other/Cargo.toml", package("")),
            ("loose/Cargo.toml", package("")),
        ];
        let memory = Memory::new(files.map(|(p, t)| (PathBuf::from(p), t.into_bytes())));
        let members = Members::find(&memory);
        let dirs: Vec<_> = members.dirs.iter().map(|d| d.to_string_lossy()).collect();
        assert_eq!(dirs, ["", "a", "b", "b/deep/c", "crates/d", "off/on", "vendor/shared"]);
        assert_eq!(members.wrong, []);
        let whole = Whole::new(&memory);
        assert!(whole.lists(Path::new("vendor/shared/Cargo.toml")) && !whole.lists(Path::new("vendor/other/Cargo.toml")));
    }

    /// The least a caller's tree may say: what [`Files`] asks for and nothing more.
    struct Plain(Memory);

    impl Files for Plain {
        fn root(&self) -> &Path {
            self.0.root()
        }
        fn paths(&self) -> &[PathBuf] {
            self.0.paths()
        }
        fn has(&self, path: &Path) -> bool {
            self.0.has(path)
        }
        fn read(&self, path: &Path) -> Option<Vec<u8>> {
            self.0.read(path)
        }
    }

    #[test]
    fn a_member_that_cargo_vendor_wrote_stays_in_a_tree_that_lists_no_directory() {
        let files = [
            ("Cargo.toml", "[workspace]\nmembers = [\"deps/used\"]\n"),
            ("deps/used/Cargo.toml", "[package]\nname = \"used\"\n"),
            ("deps/used/.cargo-checksum.json", "{}"),
            ("deps/used/src/lib.rs", ""),
            ("deps/other/Cargo.toml", "[package]\nname = \"other\"\n"),
            ("deps/other/.cargo-checksum.json", "{}"),
            ("deps/other/src/lib.rs", ""),
        ];
        let plain = Plain(Memory::new(files.map(|(p, t)| (PathBuf::from(p), t.as_bytes().to_vec()))));
        let paths: Vec<String> = Whole::new(&plain).paths().iter().map(|p| p.display().to_string()).collect();
        assert_eq!(paths, ["Cargo.toml", "deps/used/Cargo.toml", "deps/used/src/lib.rs"]);
    }

    #[test]
    fn a_member_that_is_not_there_or_is_a_workspace_is_wrong() {
        let files = [
            ("Cargo.toml", "[workspace]\nmembers = [\"a\", \"gone\"]\n"),
            ("a/Cargo.toml", "[package]\nname = \"a\"\n[dependencies]\nw = { path = \"../w\" }\nfar = { path = \"../../far\" }\n"),
            ("w/Cargo.toml", "[workspace]\n"),
        ];
        let members = Members::find(&Memory::new(files.map(|(p, t)| (PathBuf::from(p), t.as_bytes().to_vec()))));
        let mut wrong: Vec<_> = members.wrong.iter().map(|(p, _)| p.to_string_lossy()).collect();
        wrong.sort();
        assert_eq!(wrong, ["Cargo.toml", "a/Cargo.toml"]);
    }
}
