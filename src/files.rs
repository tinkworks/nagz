//! Where a tree's files come from: a directory on disk, or files held in memory (a git object
//! store, an API's answer) so a caller never writes a checkout to lint it.
//!
//! Only `.rs` files and `Cargo.toml`s matter, and only outside `target/`, `node_modules/`,
//! `vendor/` and hidden directories, unless a crate needs one there ([`crate::needed`]): then it is asked for by its path.

use crate::conf::{self, Outside};
use crate::units::Units;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Bound;
use std::path::{Component, Path, PathBuf};

#[cfg(all(test, unix))]
mod props;

/// Directories no Rust source worth linting is in.
pub(crate) const SKIPPED: &[&str] = &["target", "node_modules", "vendor"];

/// The directories of a package in which cargo looks for targets. Only a link with such a name is worth a look: a tree may
/// have thousands of others.
const SOUGHT: &[&str] = &["src", "bin", "tests", "benches", "examples"];

/// Whether the directory `name` is left out when a tree is listed.
pub(crate) fn skipped(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy();
    (name.starts_with('.') && name != "." && name != "..") || SKIPPED.contains(&&*name)
}

/// Whether a file of this name is one that this tool reads.
pub(crate) fn named(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy());
    path.extension().is_some_and(|e| e == "rs") || matches!(name.as_deref(), Some("Cargo.toml" | "clippy.toml" | ".clippy.toml"))
}

/// Is `path` (relative to the tree's root) a file this tool reads?
pub(crate) fn wanted(path: &Path) -> bool {
    named(path) && listed_dir(path)
}

/// Whether no directory above `path` is left out.
fn listed_dir(path: &Path) -> bool {
    !path.parent().into_iter().flat_map(Path::components).any(|c| skipped(c.as_os_str()))
}

/// What a directory holds, at any depth.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    /// Its files that [`Files::paths`] would have.
    pub paths: Vec<PathBuf>,
    /// The symbolic links beside them: those with such a file's name, and those to a directory. A directory on disk gives
    /// of these only the ones where cargo looks for targets.
    pub links: Vec<PathBuf>,
    /// The directories that couldn't be listed.
    pub unlisted: Vec<PathBuf>,
    /// The directory asked for, when it is a link that leads out of the tree or to nothing: nothing in it is read.
    pub outside: Vec<PathBuf>,
}

/// A tree of files: every path in it, and each one's bytes.
pub trait Files: Sync {
    /// The root that every path starts with.
    fn root(&self) -> &Path;
    /// Every `.rs` file, `Cargo.toml` and `clippy.toml` in the tree, sorted, but for those in `target/`, `vendor/`,
    /// `node_modules/` and hidden directories and for symbolic links.
    fn paths(&self) -> &[PathBuf];
    /// Whether there is a file `path`, one that [`Files::paths`] leaves out too: a `mod target;` asks for
    /// `src/target/mod.rs`. A tree that says no of a file that it left out makes nagz miss it without a word. A link that
    /// leads to no file of the tree is one that can't be read.
    fn has(&self, path: &Path) -> bool;
    /// The symbolic links that [`Files::paths`] leaves out, as [`Listing::links`] has them.
    fn links(&self) -> &[PathBuf] {
        &[]
    }
    /// The path without links of the file or directory that `path` leads to.
    fn real(&self, path: &Path) -> PathBuf {
        path.to_path_buf()
    }
    /// The directories directly in `dir`, links to one and those that [`Files::paths`] leaves out too.
    fn dirs_in(&self, dir: &Path) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = Vec::new();
        for path in self.paths().iter().filter_map(|p| p.strip_prefix(dir).ok()) {
            let mut parts = path.components();
            if let (Some(first), Some(_)) = (parts.next(), parts.next())
                && dirs.last().is_none_or(|d| d.file_name() != Some(first.as_os_str()))
            {
                dirs.push(dir.join(first));
            }
        }
        dirs
    }
    /// What is in `dir`, a directory that [`Files::paths`] leaves out or a link to one, by paths that start with `dir`.
    fn below(&self, _dir: &Path) -> Listing {
        Listing::default()
    }
    /// Whether `dir` may have, at any depth, a module's file that [`Files::paths`] lacks: in `target/`, `vendor/` or `node_modules/`,
    /// by a link to a directory, or where nothing could be listed. A tree that says no of one makes nagz report what only such a
    /// file uses; this default knows of the last alone.
    fn omits(&self, dir: &Path) -> bool {
        self.unlisted().iter().any(|u| u.starts_with(dir) || dir.starts_with(u))
    }
    /// Whether `dir` is in a package whose files [`Files::paths`] lacks, as nagz leaves out those that `cargo vendor` wrote.
    fn left_out(&self, _dir: &Path) -> bool {
        false
    }
    /// The directories that couldn't be listed: what is in them isn't in [`Files::paths`].
    fn unlisted(&self) -> &[PathBuf] {
        &[]
    }
    /// The bytes of `path`; `None` when it can't be read.
    fn read(&self, path: &Path) -> Option<Vec<u8>>;
    /// The bytes of `path` as text; `None` when it can't be read or isn't UTF-8.
    fn text(&self, path: &Path) -> Option<String> {
        String::from_utf8(self.read(path)?).ok()
    }
    /// How many bytes `path` has; `None` when it can't be read.
    fn size(&self, path: &Path) -> Option<u64> {
        u64::try_from(self.read(path)?.len()).ok()
    }
    /// What the symlink `path` holds; `None` when it isn't one.
    fn link_to(&self, _path: &Path) -> Option<PathBuf> {
        None
    }
    /// The `.clippy.toml` or `clippy.toml` that clippy finds outside of the tree: from `from`, an absolute path that isn't
    /// in it, or else from the directory above the root, up to the top of the file system. A tree that isn't on a disk has none.
    fn clippy_toml_outside(&self, _from: Option<&Path>) -> Option<Outside> {
        None
    }
    /// What a run with flags of cargo's compiles of the tree, which nagz finds out itself.
    #[doc(hidden)]
    fn units(&self) -> Option<&Units> {
        None
    }
    /// The text of each cargo configuration above the root, as the disk has it now. A tree that isn't on a disk has none.
    fn cargo_configs_outside(&self) -> Vec<Option<String>> {
        Vec::new()
    }
    /// Whether a workspace above the root may have the root's package for a member. A tree that isn't on a disk is in none.
    fn in_a_workspace_above(&self) -> bool {
        false
    }
}

/// Whether a module's file may be in `dir`, which is a link or one of [`SKIPPED`]. Beside a package's manifest, one of those is
/// where cargo or npm keeps what it makes, and only its own `mod.rs`, or a file with its name, says that it is a module.
///
/// `known` has the directories that were looked at, by their real paths: many links may lead to one.
fn holds_a_module(files: &dyn Files, dir: &Path, known: &mut HashMap<PathBuf, bool>) -> bool {
    let Some(name) = dir.file_name().map(|n| n.to_string_lossy()) else { return false };
    // No module has such a name.
    if name.contains(['.', '-']) {
        return false;
    }
    if SKIPPED.contains(&&*name) && dir.parent().is_some_and(|up| files.has(&up.join("Cargo.toml"))) {
        return files.has(&dir.join("mod.rs")) || files.has(&dir.with_extension("rs"));
    }
    *known.entry(files.real(dir)).or_insert_with(|| {
        let Listing { paths, links, unlisted, outside } = files.below(dir);
        !(paths.is_empty() && links.is_empty() && unlisted.is_empty() && outside.is_empty())
    })
}

/// How many symlinks one path goes through before it is taken for a loop, as Linux has it.
const MOST_LINKS: usize = 40;

/// How many bytes a path may have that Linux takes.
pub(crate) const LONGEST: usize = 4096;

/// The path that a manifest in `dir` names with `path`, as [`Files::paths`] names it. A `./` at its start says nothing,
/// and `dir` is `""` for the root of a tree at a base, where [`lexical`] would keep it.
pub(crate) fn named_in(dir: &Path, path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    lexical(&dir.join(path.strip_prefix(".").unwrap_or(path)))
}

/// `a/b/../c` as `a/c`, by the names alone: for paths that are compared and not opened, where no symlink is asked. A leading `.`
/// stays: a tree listed from `.` names its files `./src/..`. What climbs out of where the path starts keeps its `..`.
pub(crate) fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir if !out.as_os_str().is_empty() => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => drop(out.pop()),
                Some(Component::CurDir) => out = PathBuf::from(".."),
                Some(Component::RootDir | Component::Prefix(_)) => {}
                Some(Component::ParentDir) | None => out.push(".."),
            },
            other => out.push(other),
        }
    }
    out
}

/// `path` as [`Files::paths`] names it: a `#[path]` may climb (`a/b/../c.rs`), and a tree's paths don't. Only what
/// comes after the root is changed, since a root may climb itself (`../..`). As the file system does, a `..` leaves the
/// directory that a symlink leads to and not the one it is in. A climb out of the root and back in by its name
/// (`../pkg/src/b.rs`) is a path inside it, where the root's own path has that name: a tree in memory has none.
/// `props` holds this against the kernel.
pub(crate) fn normalize(path: &Path, files: &dyn Files) -> PathBuf {
    let root = files.root();
    // An absolute path that starts elsewhere may climb into the root.
    let Some(inside) = path.strip_prefix(root).ok().or(path.is_absolute().then_some(path)) else { return path.to_path_buf() };
    let climbs = inside.components().any(|c| c == Component::ParentDir);
    if !climbs {
        return root.join(inside.components().filter(|c| *c != Component::CurDir).collect::<PathBuf>());
    }
    // The parts that are left, the next one last.
    let parts = |path: &Path| path.components().rev().map(|part| part.as_os_str().to_owned()).collect::<Vec<_>>();
    let mut todo = parts(inside);
    let (mut out, mut links) = (PathBuf::new(), 0);
    while let Some(next) = todo.pop() {
        let Some(part) = Path::new(&next).components().next() else { continue };
        match part {
            Component::CurDir => {}
            // Nothing is above `/`: `pop` leaves it as it is.
            Component::ParentDir if matches!(out.components().next_back(), Some(Component::Normal(_) | Component::RootDir)) => {
                out.pop();
            }
            _ => out.push(part),
        }
        // Only a climb asks the file system, and not for what the whole path names, nor for a path longer than any that it takes.
        if !todo.is_empty()
            && links < MOST_LINKS
            && out.as_os_str().len() <= LONGEST
            && matches!(part, Component::Normal(_))
            && let Some(to) = files.link_to(&root.join(&out))
        {
            links += 1;
            out.pop();
            // An absolute one inside the root is the same as one from there, wherever the link is.
            let from_root = to.strip_prefix(root).ok().filter(|_| to.is_absolute()).map(Path::to_path_buf);
            if from_root.is_some() {
                out = PathBuf::new();
            }
            todo.extend(parts(&from_root.unwrap_or(to)));
        }
    }
    root.join(back_inside(root, &out).unwrap_or(out))
}

/// `out`, a path from `root`, without the names by which it leaves the root and comes back into it: `src/b.rs` for
/// `../pkg/src/b.rs` from `/w/pkg`. `None` when it stays inside, ends outside, or the root's own path doesn't say.
fn back_inside(root: &Path, out: &Path) -> Option<PathBuf> {
    if out.is_absolute() {
        return out.strip_prefix(root).ok().map(Path::to_path_buf);
    }
    let ups = out.components().take_while(|c| *c == Component::ParentDir).count();
    let mut above = root.components();
    for _ in 0..ups {
        above.next_back().filter(|c| matches!(c, Component::Normal(_)))?;
    }
    let names = root.strip_prefix(above.as_path()).ok()?;
    let rest: PathBuf = out.components().skip(ups).collect();
    (ups > 0).then(|| rest.strip_prefix(names).ok().map(Path::to_path_buf)).flatten()
}

/// A directory on disk, listed once. What the listing leaves out is looked at when it is asked for.
pub struct Dir {
    /// With no link and no `..` in it: paths are compared as text.
    root: PathBuf,
    listing: Listing,
    set: HashSet<PathBuf>,
    /// What the listing left out without a word: every directory of [`SKIPPED`], and every link that isn't in it.
    left_out: Vec<PathBuf>,
    /// The tree that `root` is in: what a link leads to outside of it isn't read.
    tree: PathBuf,
}

impl Dir {
    /// List the files under `root`.
    #[must_use]
    pub fn new(root: &Path) -> Dir {
        Dir::new_in(root, root)
    }

    /// List the files under `root`, a directory of `tree`.
    pub(crate) fn new_in(root: &Path, tree: &Path) -> Dir {
        let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let (root, tree) = (real(root), real(tree));
        let (mut listing, mut left_out) = (Listing::default(), Vec::new());
        walk(&root, &mut listing, &mut left_out);
        listing.paths.sort();
        let set = listing.paths.iter().cloned().collect();
        Dir { root, listing, set, left_out, tree }
    }

    /// Whether a module's file may be behind a link that `known` doesn't have, or in a directory of [`SKIPPED`]: git ignores both.
    pub(crate) fn ignored(&self, known: impl Fn(&Path) -> bool) -> bool {
        let mut looked_at = HashMap::new();
        self.left_out.iter().chain(&self.listing.links).any(|p| {
            let link = std::fs::symlink_metadata(p).is_ok_and(|m| m.is_symlink());
            if link && known(p) {
                return false;
            }
            if std::fs::metadata(p).is_ok_and(|m| m.is_dir()) {
                holds_a_module(self, p, &mut looked_at)
            } else {
                p.extension().is_some_and(|e| e == "rs")
            }
        })
    }

    /// Where `path` leads, when that is in the tree.
    fn inside(&self, path: &Path) -> Option<PathBuf> {
        std::fs::canonicalize(path).ok().filter(|real| real.starts_with(&self.tree))
    }
}

fn walk(dir: &Path, out: &mut Listing, left_out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        out.unlisted.push(dir.to_path_buf());
        return;
    };
    for entry in entries {
        let Some((entry, kind)) = entry.ok().and_then(|e| e.file_type().ok().map(|kind| (e, kind))) else {
            // Something is here, and not what.
            if out.unlisted.last().is_none_or(|last| last != dir) {
                out.unlisted.push(dir.to_path_buf());
            }
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            if !skipped(&entry.file_name()) {
                walk(&path, out, left_out);
            } else if SKIPPED.iter().any(|name| entry.file_name() == *name) {
                left_out.push(path);
            }
        } else if kind.is_file() {
            if named(&path) {
                out.paths.push(path);
            }
        } else if kind.is_symlink() && (named(&path) || SOUGHT.iter().any(|name| entry.file_name() == *name)) {
            out.links.push(path);
        } else if kind.is_symlink() {
            left_out.push(path);
        }
    }
}

impl Files for Dir {
    fn root(&self) -> &Path {
        &self.root
    }
    fn paths(&self) -> &[PathBuf] {
        &self.listing.paths
    }
    fn has(&self, path: &Path) -> bool {
        // A link that leads nowhere, here or above, is there and can't be read.
        let broken = |p: &&Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_symlink()) && std::fs::metadata(p).is_err();
        let there = || match std::fs::metadata(path) {
            Ok(found) => found.is_file(),
            Err(_) => {
                path.ancestors().take_while(|p| *p != self.root).find(|p| std::fs::symlink_metadata(p).is_ok()).as_ref().is_some_and(broken)
            }
        };
        self.set.contains(path) || (path.starts_with(&self.root) && there())
    }
    fn omits(&self, dir: &Path) -> bool {
        let unlisted = self.unlisted().iter().any(|u| u.starts_with(dir) || dir.starts_with(u));
        let mut left_out = self.left_out.iter().chain(&self.listing.links).filter(|p| p.starts_with(dir));
        let mut looked_at = HashMap::new();
        unlisted || left_out.any(|p| std::fs::metadata(p).is_ok_and(|m| m.is_dir()) && holds_a_module(self, p, &mut looked_at))
    }
    fn unlisted(&self) -> &[PathBuf] {
        &self.listing.unlisted
    }
    fn links(&self) -> &[PathBuf] {
        &self.listing.links
    }
    fn real(&self, path: &Path) -> PathBuf {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }
    fn dirs_in(&self, dir: &Path) -> Vec<PathBuf> {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
        let mut dirs: Vec<PathBuf> = entries.filter(|p| p.is_dir()).collect();
        dirs.sort();
        dirs
    }
    fn below(&self, dir: &Path) -> Listing {
        let mut listing = Listing::default();
        if self.inside(dir).is_some() {
            let mut left_out = Vec::new();
            walk(dir, &mut listing, &mut left_out);
            listing.paths.sort();
        } else if std::fs::canonicalize(dir).is_ok() {
            // A link out of the tree. One to nothing is no directory, for cargo too.
            listing.outside.push(dir.to_path_buf());
        }
        listing
    }
    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        // What a doc comment includes from outside of the tree is read, and no link that leads there.
        let plain = self.set.contains(path) || !path.starts_with(&self.root);
        if plain || self.inside(path).is_some() { std::fs::read(path).ok() } else { None }
    }
    fn size(&self, path: &Path) -> Option<u64> {
        // As [`Files::read`] has it, without the bytes: a file that is asked for this may be large.
        let plain = self.set.contains(path) || !path.starts_with(&self.root);
        let found = (plain || self.inside(path).is_some()).then(|| std::fs::metadata(path).ok()).flatten();
        found.filter(std::fs::Metadata::is_file).map(|m| m.len())
    }
    fn link_to(&self, path: &Path) -> Option<PathBuf> {
        std::fs::read_link(path).ok()
    }
    fn clippy_toml_outside(&self, from: Option<&Path>) -> Option<Outside> {
        conf::outside(from.or(self.root.parent())?, conf::on_disk, conf::disk_text)
    }
    fn cargo_configs_outside(&self) -> Vec<Option<String>> {
        conf::cargo_above(&self.root)
    }
    fn in_a_workspace_above(&self) -> bool {
        conf::workspace_above(&self.root)
    }
}

/// Where a path of a [`Store`] leads.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Leads {
    /// To this file or directory, if there is one.
    To(PathBuf),
    /// By a link that leads to nothing in the tree.
    Nowhere,
}

/// Every file of a tree by its path from the root, with what is known of it, and its symbolic links.
pub(crate) struct Store<T> {
    files: BTreeMap<PathBuf, T>,
    /// Where each leads, as the link says it.
    links: BTreeMap<PathBuf, PathBuf>,
    paths: Vec<PathBuf>,
    /// Those that [`Files::links`] gives.
    shown: Vec<PathBuf>,
}

/// Whether there is something in `dir`.
fn holds<T>(map: &BTreeMap<PathBuf, T>, dir: &Path) -> bool {
    // A directory's paths follow it: paths compare by component.
    map.range::<Path, _>((Bound::Excluded(dir), Bound::Unbounded)).next().is_some_and(|(p, _)| p.starts_with(dir))
}

impl<T> Store<T> {
    pub(crate) fn new(files: BTreeMap<PathBuf, T>, links: BTreeMap<PathBuf, PathBuf>) -> Store<T> {
        let paths = files.keys().filter(|p| wanted(p)).cloned().collect();
        let mut store = Store { files, links, paths, shown: Vec::new() };
        store.shown = store.links.keys().filter(|p| listed_dir(p) && store.is_shown(p)).cloned().collect();
        store
    }

    fn is_shown(&self, link: &Path) -> bool {
        named(link) || (link.file_name().is_some_and(|n| !skipped(n)) && self.may_be_dir(link))
    }

    /// Whether `path` leads to a directory, or out of the tree, where it may.
    fn may_be_dir(&self, path: &Path) -> bool {
        self.is_dir(path) || (!named(path) && self.leads(path) == Leads::Nowhere)
    }

    pub(crate) fn leads(&self, path: &Path) -> Leads {
        if self.links.is_empty() {
            return Leads::To(path.to_path_buf());
        }
        let mut todo: Vec<PathBuf> = path.components().rev().map(|c| PathBuf::from(c.as_os_str())).collect();
        // How many of `todo` no link named, once one was followed: what a link names has to be there.
        let (mut at, mut followed, mut rest) = (PathBuf::new(), 0, usize::MAX);
        while let Some(part) = todo.pop() {
            match part.components().next() {
                Some(Component::Normal(_)) => at.push(&part),
                Some(Component::ParentDir) if !at.pop() => return Leads::Nowhere,
                Some(Component::RootDir | Component::Prefix(_)) => return Leads::Nowhere,
                _ => {}
            }
            if let Some(to) = self.links.get(&at) {
                followed += 1;
                // As many as Linux follows.
                if followed > 40 {
                    return Leads::Nowhere;
                }
                rest = rest.min(todo.len());
                at.pop();
                todo.extend(to.components().rev().map(|c| PathBuf::from(c.as_os_str())));
            } else if todo.len() >= rest && !(self.files.contains_key(&at) || self.holds(&at)) {
                return Leads::Nowhere;
            }
        }
        Leads::To(at)
    }

    fn holds(&self, dir: &Path) -> bool {
        dir.as_os_str().is_empty() || holds(&self.files, dir) || holds(&self.links, dir)
    }

    fn is_dir(&self, path: &Path) -> bool {
        matches!(self.leads(path), Leads::To(to) if self.holds(&to))
    }

    /// What is known of the file that `path` leads to, with its path.
    pub(crate) fn get(&self, path: &Path) -> Option<(&Path, &T)> {
        match self.leads(path) {
            Leads::To(to) => self.files.get_key_value(&to).map(|(p, t)| (p.as_path(), t)),
            Leads::Nowhere => None,
        }
    }

    pub(crate) fn has(&self, path: &Path) -> bool {
        self.files.contains_key(path)
            || match self.leads(path) {
                Leads::To(to) => self.files.contains_key(&to),
                Leads::Nowhere => true,
            }
    }

    pub(crate) fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    pub(crate) fn links(&self) -> &[PathBuf] {
        &self.shown
    }

    pub(crate) fn real(&self, path: &Path) -> PathBuf {
        match self.leads(path) {
            Leads::To(to) => to,
            Leads::Nowhere => path.to_path_buf(),
        }
    }

    /// The paths below `dir`, with those of its links, from `dir`.
    fn inside<'a, V>(map: &'a BTreeMap<PathBuf, V>, dir: &'a Path) -> impl Iterator<Item = &'a Path> {
        let below = map.range::<Path, _>((Bound::Excluded(dir), Bound::Unbounded)).map(|(p, _)| p.as_path());
        below.take_while(move |p| p.starts_with(dir)).filter_map(move |p| p.strip_prefix(dir).ok())
    }

    pub(crate) fn dirs_in(&self, dir: &Path) -> Vec<PathBuf> {
        let Leads::To(real) = self.leads(dir) else { return Vec::new() };
        let of_files = Store::<T>::inside(&self.files, &real).filter(|p| p.components().count() > 1);
        // A link that leads out of the tree may lead to a directory: nothing here says that it doesn't.
        let of_links = Store::<T>::inside(&self.links, &real).filter(|p| p.components().count() > 1 || self.may_be_dir(&real.join(p)));
        let first = |p: &Path| p.components().next().map(|c| dir.join(c));
        let mut dirs: Vec<PathBuf> = of_files.chain(of_links).filter_map(first).collect();
        dirs.sort();
        dirs.dedup();
        dirs
    }

    pub(crate) fn below(&self, dir: &Path) -> Listing {
        let Leads::To(real) = self.leads(dir) else { return Listing { outside: vec![dir.to_path_buf()], ..Listing::default() } };
        let paths = Store::<T>::inside(&self.files, &real).filter(|p| wanted(p)).map(|p| dir.join(p)).collect();
        let links = Store::<T>::inside(&self.links, &real).filter(|p| listed_dir(p) && self.is_shown(&real.join(p)));
        Listing { paths, links: links.map(|p| dir.join(p)).collect(), ..Listing::default() }
    }

    /// [`Files::omits`], of the store of `files`.
    pub(crate) fn omits(&self, files: &dyn Files, dir: &Path) -> bool {
        // The directories of [`SKIPPED`] that aren't in another.
        let mut left_out: BTreeSet<PathBuf> = BTreeSet::new();
        for path in Store::<T>::inside(&self.files, dir).filter(|p| named(p) && !listed_dir(p)) {
            let at = path.iter().position(skipped).unwrap_or_default();
            left_out.insert(dir.join(path.iter().take(at + 1).collect::<PathBuf>()));
        }
        let links = Store::<T>::inside(&self.links, dir).filter(|p| listed_dir(p)).map(|p| dir.join(p)).filter(|p| self.may_be_dir(p));
        let mut looked_at = HashMap::new();
        files.unlisted().iter().any(|u| u.starts_with(dir) || dir.starts_with(u))
            || left_out.into_iter().chain(links).any(|p| holds_a_module(files, &p, &mut looked_at))
    }

    /// What the link `path` says, when it is one.
    pub(crate) fn link(&self, path: &Path) -> Option<PathBuf> {
        self.links.get(path).cloned()
    }
}

/// Files held in memory, by their path from the tree's root (`crates/a/src/lib.rs`).
pub struct Memory {
    store: Store<Vec<u8>>,
}

impl Default for Memory {
    fn default() -> Memory {
        Memory::new([])
    }
}

impl Memory {
    /// The tree of `files`. [`Files::paths`] leaves out what this tool doesn't read: what is not `.rs`, `Cargo.toml` or
    /// `clippy.toml`, or is under `target/`, `vendor/` or a hidden directory. A crate may still load it by a `mod`.
    #[must_use]
    pub fn new(files: impl IntoIterator<Item = (PathBuf, Vec<u8>)>) -> Memory {
        Memory { store: Store::new(files.into_iter().collect(), BTreeMap::new()) }
    }

    /// [`Memory::new`] with symbolic links: the path of each and what it says, `../shared/gen.rs`.
    #[must_use]
    pub fn with_links(files: impl IntoIterator<Item = (PathBuf, Vec<u8>)>, links: impl IntoIterator<Item = (PathBuf, PathBuf)>) -> Memory {
        Memory { store: Store::new(files.into_iter().collect(), links.into_iter().collect()) }
    }
}

impl Files for Memory {
    fn root(&self) -> &Path {
        Path::new("")
    }
    fn paths(&self) -> &[PathBuf] {
        self.store.paths()
    }
    fn has(&self, path: &Path) -> bool {
        self.store.has(path)
    }
    fn links(&self) -> &[PathBuf] {
        self.store.links()
    }
    fn real(&self, path: &Path) -> PathBuf {
        self.store.real(path)
    }
    fn dirs_in(&self, dir: &Path) -> Vec<PathBuf> {
        self.store.dirs_in(dir)
    }
    fn omits(&self, dir: &Path) -> bool {
        self.store.omits(self, dir)
    }
    fn below(&self, dir: &Path) -> Listing {
        self.store.below(dir)
    }
    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        self.store.get(path).map(|(_, bytes)| bytes.clone())
    }
    fn link_to(&self, path: &Path) -> Option<PathBuf> {
        self.store.link(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_lists_only_what_is_read_and_has_the_rest() {
        let m = Memory::new([
            (PathBuf::from("Cargo.toml"), Vec::new()),
            (PathBuf::from("a/src/lib.rs"), Vec::new()),
            (PathBuf::from("a/README.md"), Vec::new()),
            (PathBuf::from("target/debug/x.rs"), Vec::new()),
            (PathBuf::from(".hidden/y.rs"), Vec::new()),
        ]);
        assert_eq!(m.paths(), [PathBuf::from("Cargo.toml"), PathBuf::from("a/src/lib.rs")]);
        assert!(m.has(Path::new("a/src/lib.rs")) && m.has(Path::new("target/debug/x.rs")));
        assert!(!m.has(Path::new("a/src")) && !m.has(Path::new("a/src/b.rs")));
    }

    #[test]
    fn a_link_leads_where_it_says_inside_the_tree() {
        let files = ["shared/gen.rs", "shared/plat/mod.rs", "shared/plat/target/x.rs", "shared/plat/in/a.rs", "src/lib.rs"];
        let links = [
            ("src/gen.rs", "../shared/gen.rs"),
            ("src/plat", "../shared/plat"),
            ("src/again.rs", "gen.rs"),
            ("src/up", ".."),
            ("src/out.rs", "../../out.rs"),
            ("src/abs.rs", "/etc/out.rs"),
            ("src/gone.rs", "nothing.rs"),
            ("src/round.rs", "round.rs"),
            ("src/lost", "../nothing"),
            ("shared/plat/b.rs", "mod.rs"),
            ("README", "shared"),
            ("notes", "shared/gen.rs"),
        ];
        let links = links.map(|(a, b)| (PathBuf::from(a), PathBuf::from(b)));
        let m = Memory::with_links(files.map(|p| (PathBuf::from(p), p.as_bytes().to_vec())), links);
        let read = |p: &str| (m.has(Path::new(p)), m.read(Path::new(p)).map(|b| String::from_utf8(b).expect("UTF-8")));
        for (path, to) in [
            ("src/gen.rs", "shared/gen.rs"),
            ("src/again.rs", "shared/gen.rs"),
            ("src/plat/mod.rs", "shared/plat/mod.rs"),
            ("src/plat/b.rs", "shared/plat/mod.rs"),
            ("src/up/src/up/src/lib.rs", "src/lib.rs"),
        ] {
            assert_eq!(read(path), (true, Some(to.to_string())), "{path}");
            assert_eq!(m.real(Path::new(path)), Path::new(to), "{path}");
        }
        for path in ["src/lost/mod.rs", "src/out.rs", "src/abs.rs", "src/gone.rs", "src/round.rs"] {
            assert_eq!(read(path), (true, None), "{path}");
        }
        for path in ["src/plat", "src/plat/c.rs", "src/plat/c/mod.rs", "src/gen.rs/c.rs", "src/other.rs"] {
            assert_eq!(read(path), (false, None), "{path}");
        }
        let shown: Vec<_> = m.links().iter().map(|p| p.to_string_lossy()).collect();
        assert_eq!(
            shown,
            [
                "README",
                "shared/plat/b.rs",
                "src/abs.rs",
                "src/again.rs",
                "src/gen.rs",
                "src/gone.rs",
                "src/lost",
                "src/out.rs",
                "src/plat",
                "src/round.rs",
                "src/up"
            ]
        );
        // A link that leads to nothing in the tree may lead to a directory out of it: one of a member, say.
        assert_eq!(m.dirs_in(Path::new("src")), [PathBuf::from("src/lost"), PathBuf::from("src/plat"), PathBuf::from("src/up")]);
        assert_eq!(m.below(Path::new("src/lost")), Listing { outside: vec![PathBuf::from("src/lost")], ..Listing::default() });
        let below = m.below(Path::new("src/plat"));
        assert_eq!(below.paths, [PathBuf::from("src/plat/in/a.rs"), PathBuf::from("src/plat/mod.rs")]);
        assert_eq!(below.links, [PathBuf::from("src/plat/b.rs")]);
    }

    /// No files under a root, and some symlinks.
    struct Links(PathBuf, &'static [(&'static str, &'static str)]);

    impl Files for Links {
        fn root(&self) -> &Path {
            &self.0
        }
        fn paths(&self) -> &[PathBuf] {
            &[]
        }
        fn has(&self, _: &Path) -> bool {
            false
        }
        fn read(&self, _: &Path) -> Option<Vec<u8>> {
            None
        }
        fn link_to(&self, path: &Path) -> Option<PathBuf> {
            self.1.iter().find(|(at, _)| Path::new(at) == path).map(|(_, to)| PathBuf::from(to))
        }
    }

    #[test]
    fn lexical_keeps_a_leading_dot_and_what_climbs_out() {
        assert_eq!(lexical(Path::new("./src/a/../b.rs")), Path::new("./src/b.rs"));
        assert_eq!(lexical(Path::new("src/a/../b.rs")), Path::new("src/b.rs"));
        assert_eq!(lexical(Path::new("./src/../../b.rs")), Path::new("../b.rs"));
        assert_eq!(lexical(Path::new("src/../../../b.rs")), Path::new("../../b.rs"));
        assert_eq!(lexical(Path::new("/a/../../b.rs")), Path::new("/b.rs"));
    }

    #[test]
    fn normalizing_keeps_the_root_as_it_is() {
        for root in ["", ".", "..", "../..", "../../../pkg", "z/../a", "/abs/z/..", "/abs", "a/"] {
            let files = Links(PathBuf::from(root), &[]);
            let of = |path: &str| normalize(&files.root().join(path), &files);
            let at = |path: &str| Path::new(root).join(path);
            assert_eq!(of("src/a/../b.rs"), at("src/b.rs"), "{root}");
            assert_eq!(of("src/./b.rs"), at("src/b.rs"), "{root}");
            assert_eq!(of("../b.rs"), at("../b.rs"), "{root}");
            assert_eq!(of("../../x/../b.rs"), at("../../b.rs"), "{root}");
        }
    }

    #[test]
    fn a_climb_out_of_a_symlink_leaves_where_it_leads() {
        let links = &[
            ("r/a", "other/deep"),
            ("r/b", "/else/where"),
            ("r/c", "/r/x"),
            ("r/loop", "loop"),
            ("r/other/deep/l", "../m"),
            ("r/d", "a"),
            ("r/e", "./d/"),
            ("r/g", "other/../d"),
        ];
        let files = Links(PathBuf::from("r"), links);
        let of = |path: &str| normalize(Path::new(path), &files);
        assert_eq!(of("r/a/../f.rs"), Path::new("r/other/f.rs"));
        assert_eq!(of("r/a/l/../f.rs"), Path::new("r/other/f.rs"));
        // Links that lead to links.
        assert_eq!(of("r/d/../f.rs"), Path::new("r/other/f.rs"));
        assert_eq!(of("r/e/../f.rs"), Path::new("r/other/f.rs"));
        assert_eq!(of("r/g/../f.rs"), Path::new("r/other/f.rs"));
        assert_eq!(of("r/x/../d"), Path::new("r/d"));
        assert_eq!(of("r/a/f.rs"), Path::new("r/a/f.rs"));
        assert_eq!(of("r/b/../f.rs"), Path::new("/else/f.rs"));
        let _ = of("r/loop/../f.rs");
        let files = Links(PathBuf::from("/r"), &[("/r/c", "/r/x/y")]);
        assert_eq!(normalize(Path::new("/r/c/../f.rs"), &files), Path::new("/r/x/f.rs"));
        // An absolute link starts from the root wherever it is, not from the link's directory.
        let files = Links(PathBuf::from("/r"), &[("/r/a/c", "/r/x/y"), ("/r/a/d", "/r/../r/x/y")]);
        assert_eq!(normalize(Path::new("/r/a/c/../f.rs"), &files), Path::new("/r/x/f.rs"));
        assert_eq!(normalize(Path::new("/r/a/d/../f.rs"), &files), Path::new("/r/x/f.rs"));
    }

    #[test]
    fn a_climb_out_of_the_root_and_back_is_a_path_from_the_root() {
        let of = |root: &str, path: &str| {
            let files = Links(PathBuf::from(root), &[]);
            normalize(&files.root().join(path), &files)
        };
        assert_eq!(of("/w/p", "src/../../p/src/b.rs"), Path::new("/w/p/src/b.rs"));
        assert_eq!(of("/w/p", "../../w/p/b.rs"), Path::new("/w/p/b.rs"));
        assert_eq!(of("w/p", "../p/b.rs"), Path::new("w/p/b.rs"));
        // An absolute path, from beside the root and from above everything.
        assert_eq!(of("/w/p", "/w/q/../p/b.rs"), Path::new("/w/p/b.rs"));
        assert_eq!(of("/w/p", "/../w/p/b.rs"), Path::new("/w/p/b.rs"));
        assert_eq!(of("/w/p", "/w/q/../b.rs"), Path::new("/w/b.rs"));
        // It ends beside the root, or the root's path doesn't say what its directory is called.
        assert_eq!(of("/w/p", "../q/b.rs"), Path::new("/w/p/../q/b.rs"));
        assert_eq!(of("/w/p", "../../p/b.rs"), Path::new("/w/p/../../p/b.rs"));
        assert_eq!(of("", "../p/b.rs"), Path::new("../p/b.rs"));
        assert_eq!(of("../p", "../p/b.rs"), Path::new("../p/b.rs"));
        assert_eq!(of("..", "../p/b.rs"), Path::new("../../p/b.rs"));
    }
}
