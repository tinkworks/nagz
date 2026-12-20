//! Where a tree's files come from: a directory on disk, or files held in memory (a git object
//! store, an API's answer) so a caller never writes a checkout to lint it.
//!
//! Only `.rs` files and `Cargo.toml`s matter, and only outside `target/`, `node_modules/`,
//! `vendor/` and hidden directories.

use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path, PathBuf};

/// Directories no Rust source worth linting is in.
const SKIPPED: &[&str] = &["target", "node_modules", "vendor"];

/// Is `path` (relative to the tree's root) a file this tool reads?
pub(crate) fn wanted(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy());
    let kind =
        path.extension().is_some_and(|e| e == "rs") || matches!(name.as_deref(), Some("Cargo.toml" | "clippy.toml" | ".clippy.toml"));
    let skipped = path.parent().into_iter().flat_map(Path::components).any(|c| {
        let c = c.as_os_str().to_string_lossy();
        c.starts_with('.') || SKIPPED.contains(&&*c)
    });
    kind && !skipped
}

/// A tree of files: every path in it, and each one's bytes.
pub trait Files: Sync {
    /// The root that every path starts with.
    fn root(&self) -> &Path;
    /// Every `.rs` file, `Cargo.toml` and `clippy.toml` in the tree, sorted.
    fn paths(&self) -> &[PathBuf];
    /// Whether `path` is one of [`Files::paths`].
    fn has(&self, path: &Path) -> bool;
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
    /// What the symlink `path` holds; `None` when it isn't one.
    fn link(&self, _path: &Path) -> Option<PathBuf> {
        None
    }
}

/// How many symlinks one path goes through before it is taken for a loop, as Linux has it.
const MOST_LINKS: usize = 40;

/// `a/b/../c` as `a/c`, by the names alone: for paths that are compared and not opened, where no symlink is asked. A leading `.`
/// stays: a tree listed from `.` names its files `./src/..`.
pub(crate) fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir if !out.as_os_str().is_empty() => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// `path` as [`Files::paths`] names it: a `#[path]` may climb (`a/b/../c.rs`), and a tree's paths don't. Only what
/// comes after the root is changed, since a root may climb itself (`../..`). As the file system does, a `..` leaves the
/// directory that a symlink leads to and not the one it is in.
pub(crate) fn normalize(path: &Path, files: &dyn Files) -> PathBuf {
    let root = files.root();
    let Ok(inside) = path.strip_prefix(root) else { return path.to_path_buf() };
    let climbs = inside.components().any(|c| c == Component::ParentDir);
    let mut todo: Vec<PathBuf> = vec![inside.to_path_buf()];
    let (mut out, mut links) = (PathBuf::new(), 0);
    while let Some(next) = todo.pop() {
        let mut parts = next.components();
        let Some(part) = parts.next() else { continue };
        let rest = parts.as_path().to_path_buf();
        match part {
            Component::CurDir => {}
            Component::ParentDir if matches!(out.components().next_back(), Some(Component::Normal(_))) => {
                out.pop();
            }
            _ => out.push(part),
        }
        if !rest.as_os_str().is_empty() {
            todo.push(rest);
        }
        // Only a climb asks the file system, and not for what the whole path names.
        if climbs
            && !todo.is_empty()
            && links < MOST_LINKS
            && matches!(part, Component::Normal(_))
            && let Some(to) = files.link(&root.join(&out))
        {
            links += 1;
            out.pop();
            // An absolute one inside the root is the same as one from there.
            let to = to.strip_prefix(root).ok().filter(|_| to.is_absolute()).map(Path::to_path_buf).unwrap_or(to);
            todo.push(to);
        }
    }
    root.join(out)
}

/// A directory on disk, listed once.
pub struct Dir {
    root: PathBuf,
    paths: Vec<PathBuf>,
    set: HashSet<PathBuf>,
    unlisted: Vec<PathBuf>,
}

impl Dir {
    /// List the files under `root`.
    #[must_use]
    pub fn new(root: &Path) -> Dir {
        let (mut paths, mut unlisted) = (Vec::new(), Vec::new());
        walk(root, root, &mut paths, &mut unlisted);
        paths.sort();
        let set = paths.iter().cloned().collect();
        Dir { root: root.to_path_buf(), paths, set, unlisted }
    }
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>, unlisted: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        unlisted.push(dir.to_path_buf());
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if kind.is_dir() {
            if !name.starts_with('.') && !SKIPPED.contains(&&*name) {
                walk(root, &path, out, unlisted);
            }
        } else if kind.is_file() && wanted(path.strip_prefix(root).unwrap_or(&path)) {
            out.push(path);
        }
    }
}

impl Files for Dir {
    fn root(&self) -> &Path {
        &self.root
    }
    fn paths(&self) -> &[PathBuf] {
        &self.paths
    }
    fn has(&self, path: &Path) -> bool {
        self.set.contains(path)
    }
    fn unlisted(&self) -> &[PathBuf] {
        &self.unlisted
    }
    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        std::fs::read(path).ok()
    }
    fn link(&self, path: &Path) -> Option<PathBuf> {
        std::fs::read_link(path).ok()
    }
}

/// Files held in memory, by their path from the tree's root (`crates/a/src/lib.rs`).
#[derive(Default)]
pub struct Memory {
    files: BTreeMap<PathBuf, Vec<u8>>,
    paths: Vec<PathBuf>,
}

impl Memory {
    /// The tree of `files`; a path this tool doesn't read (not `.rs`, `Cargo.toml` or `clippy.toml`, or under
    /// `target/` or a hidden directory) is dropped.
    #[must_use]
    pub fn new(files: impl IntoIterator<Item = (PathBuf, Vec<u8>)>) -> Memory {
        let files: BTreeMap<PathBuf, Vec<u8>> = files.into_iter().filter(|(p, _)| wanted(p)).collect();
        let paths = files.keys().cloned().collect();
        Memory { files, paths }
    }
}

impl Files for Memory {
    fn root(&self) -> &Path {
        Path::new("")
    }
    fn paths(&self) -> &[PathBuf] {
        &self.paths
    }
    fn has(&self, path: &Path) -> bool {
        self.files.contains_key(path)
    }
    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        self.files.get(path).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_keeps_only_what_is_read() {
        let m = Memory::new([
            (PathBuf::from("Cargo.toml"), Vec::new()),
            (PathBuf::from("a/src/lib.rs"), Vec::new()),
            (PathBuf::from("a/README.md"), Vec::new()),
            (PathBuf::from("target/debug/x.rs"), Vec::new()),
            (PathBuf::from(".hidden/y.rs"), Vec::new()),
        ]);
        assert_eq!(m.paths(), [PathBuf::from("Cargo.toml"), PathBuf::from("a/src/lib.rs")]);
        assert!(m.has(Path::new("a/src/lib.rs")));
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
        fn link(&self, path: &Path) -> Option<PathBuf> {
            self.1.iter().find(|(at, _)| Path::new(at) == path).map(|(_, to)| PathBuf::from(to))
        }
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
    }
}
