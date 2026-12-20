//! Where a tree's files come from: a directory on disk, or files held in memory (a git object
//! store, an API's answer) so a caller never writes a checkout to lint it.
//!
//! Only `.rs` files and `Cargo.toml`s matter, and only outside `target/`, `node_modules/`,
//! `vendor/` and hidden directories.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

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
}
