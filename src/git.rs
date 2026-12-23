//! The two sides of a change in a git checkout: a commit's tree, read from the object store, and the working
//! tree. Paths are relative to the directory git runs in, so a subdirectory of a repository works too.

use crate::files::{Dir, Files, Listing, Store, named};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Git couldn't answer: not a repository, an unknown revision, or git not installed.
#[derive(Debug)]
pub struct GitError(pub String);

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// `git -C dir args...`'s standard output.
fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, GitError> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| GitError(format!("git {}: {e}", args.join(" "))))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        return Err(GitError(format!("git {}: {}", args.join(" "), why.trim())));
    }
    Ok(out.stdout)
}

/// NUL-separated paths as `PathBuf`s.
fn nul_paths(bytes: &[u8]) -> Vec<PathBuf> {
    bytes.split(|&b| b == 0).filter(|p| !p.is_empty()).map(|p| PathBuf::from(String::from_utf8_lossy(p).into_owned())).collect()
}

/// The commit where `rev`'s history and `HEAD`'s meet, in full.
///
/// # Errors
/// When git can't answer.
pub fn merge_base(dir: &Path, rev: &str) -> Result<String, GitError> {
    let out = git(dir, &["merge-base", rev, "HEAD"])?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

/// Every path under `dir` that differs between `commit` and the working tree: changed, added, deleted or
/// untracked (and not ignored). A rename is a deletion and an addition.
///
/// # Errors
/// When git can't answer.
pub fn changed_since(dir: &Path, commit: &str) -> Result<Vec<PathBuf>, GitError> {
    let mut paths = nul_paths(&git(dir, &["diff", "-z", "--name-only", "--no-renames", "--relative", commit, "--", "."])?);
    paths.extend(nul_paths(&git(dir, &["ls-files", "-z", "--others", "--exclude-standard", "--", "."])?));
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// `git cat-file --batch`, one object at a time.
struct Batch {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Batch {
    fn read(&mut self, oid: &str) -> Option<Vec<u8>> {
        writeln!(self.stdin, "{oid}").ok()?;
        self.stdin.flush().ok()?;
        let mut header = String::new();
        self.stdout.read_line(&mut header).ok()?;
        let mut words = header.split_whitespace();
        if words.next() != Some(oid) || words.next() != Some("blob") {
            return None;
        }
        let size: usize = words.next()?.parse().ok()?;
        let mut bytes = vec![0; size];
        self.stdout.read_exact(&mut bytes).ok()?;
        let mut newline = [0; 1];
        self.stdout.read_exact(&mut newline).ok()?;
        Some(bytes)
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The modes that git gives a symbolic link and a submodule.
const LINK: &str = "120000";
const SUBMODULE: &str = "160000";

/// A commit's tree under a directory, read from git's object store: nothing is checked out.
pub struct Commit {
    /// The object of each file.
    store: Store<String>,
    /// The submodules: git has no file of theirs.
    unlisted: Vec<PathBuf>,
    batch: Mutex<Option<Batch>>,
    failed: AtomicUsize,
}

impl Commit {
    /// The tree of `commit` under `dir`.
    ///
    /// # Errors
    /// When git can't list it.
    pub fn new(dir: &Path, commit: &str) -> Result<Commit, GitError> {
        let listing = git(dir, &["ls-tree", "-r", "-z", commit])?;
        // Every file, also one that isn't listed: a `mod` or an `include_str!` may name it.
        let (mut blobs, mut linked, mut unlisted) = (BTreeMap::new(), Vec::new(), Vec::new());
        for entry in listing.split(|&b| b == 0).filter(|e| !e.is_empty()) {
            let entry = String::from_utf8_lossy(entry);
            let Some((meta, path)) = entry.split_once('\t') else { continue };
            let mut meta = meta.split_whitespace();
            let path = PathBuf::from(path);
            match (meta.next(), meta.next(), meta.next()) {
                (Some(LINK), _, Some(oid)) => linked.push((path, oid.to_string())),
                (Some(SUBMODULE), ..) => unlisted.push(path),
                (_, Some("blob"), Some(oid)) => drop(blobs.insert(path, oid.to_string())),
                _ => {}
            }
        }
        let child = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| GitError(format!("git cat-file: {e}")))?;
        let mut batch = Batch::from_child(child);
        // A link's blob is what it says.
        let mut links = BTreeMap::new();
        for (path, oid) in linked {
            let to = batch.as_mut().and_then(|b| b.read(&oid));
            let to = to.ok_or_else(|| GitError(format!("git cat-file couldn't give the link {}", path.display())))?;
            links.insert(path, PathBuf::from(String::from_utf8_lossy(&to).into_owned()));
        }
        Ok(Commit { store: Store::new(blobs, links), unlisted, batch: Mutex::new(batch), failed: AtomicUsize::new(0) })
    }
}

impl Commit {
    /// How many of its files git couldn't give: a base side with any is no base to subtract.
    #[must_use]
    pub fn failed(&self) -> usize {
        self.failed.load(Ordering::Relaxed)
    }
}

impl Batch {
    fn from_child(mut child: Child) -> Option<Batch> {
        let stdin = child.stdin.take()?;
        let stdout = BufReader::new(child.stdout.take()?);
        Some(Batch { child, stdin, stdout })
    }
}

impl Files for Commit {
    fn root(&self) -> &Path {
        Path::new("")
    }
    fn paths(&self) -> &[PathBuf] {
        self.store.paths()
    }
    fn has(&self, path: &Path) -> bool {
        self.store.has(path)
    }
    fn unlisted(&self) -> &[PathBuf] {
        &self.unlisted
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
        let (_, oid) = self.store.get(path)?;
        let mut batch = self.batch.lock().ok()?;
        let bytes = batch.as_mut().and_then(|b| b.read(oid));
        if bytes.is_none() {
            // Out of step with git's stream or gone: no later answer can be trusted.
            *batch = None;
            self.failed.fetch_add(1, Ordering::Relaxed);
        }
        bytes
    }
    fn link_to(&self, path: &Path) -> Option<PathBuf> {
        self.store.link(path)
    }
}

/// The working tree under a directory: the files git tracks and the untracked ones it doesn't ignore.
pub struct Worktree {
    dir: PathBuf,
    store: Store<()>,
    unlisted: Vec<PathBuf>,
}

impl Worktree {
    /// The working tree under `dir`.
    ///
    /// # Errors
    /// When git can't list it.
    pub fn new(dir: &Path) -> Result<Worktree, GitError> {
        let tracked = git(dir, &["ls-files", "-z", "--stage", "--", "."])?;
        let others = git(dir, &["ls-files", "-z", "--others", "--exclude-standard", "--", "."])?;
        let staged = tracked.split(|&b| b == 0).filter_map(|entry| {
            let entry = String::from_utf8_lossy(entry);
            let (meta, path) = entry.split_once('\t')?;
            Some((PathBuf::from(path), Some(meta.split(' ').next()?.to_string())))
        });
        let (mut files, mut links, mut unlisted) = (Vec::new(), BTreeMap::new(), Vec::new());
        for (path, mode) in staged.chain(nul_paths(&others).into_iter().map(|p| (p, None))) {
            let plain = mode.as_deref().is_some_and(|m| m != LINK && m != SUBMODULE);
            if plain && !named(&path) {
                // Nothing but a `#[path]` asks for it, and a file that is gone can't be read then.
                files.push((path, ()));
                continue;
            }
            let at = dir.join(&path);
            let Ok(kind) = std::fs::symlink_metadata(&at).map(|m| m.file_type()) else { continue };
            if kind.is_symlink() {
                links.extend(std::fs::read_link(&at).ok().map(|to| (path, to)));
            } else if kind.is_dir() {
                // A submodule, or another checkout that git doesn't look into.
                unlisted.push(path);
            } else if kind.is_file() {
                files.push((path, ()));
            }
        }
        Ok(Worktree { dir: dir.to_path_buf(), store: Store::new(files.into_iter().collect(), links), unlisted })
    }
}

impl Files for Worktree {
    fn root(&self) -> &Path {
        Path::new("")
    }
    fn paths(&self) -> &[PathBuf] {
        self.store.paths()
    }
    fn has(&self, path: &Path) -> bool {
        self.store.has(path)
    }
    fn unlisted(&self) -> &[PathBuf] {
        &self.unlisted
    }
    fn links(&self) -> &[PathBuf] {
        self.store.links()
    }
    fn real(&self, path: &Path) -> PathBuf {
        self.store.real(path)
    }
    fn dirs_in(&self, dir: &Path) -> Vec<PathBuf> {
        // The disk says what a link out of the tree leads to: cargo takes only a directory.
        self.store.dirs_in(dir).into_iter().filter(|d| self.dir.join(d).is_dir()).collect()
    }
    fn omits(&self, dir: &Path) -> bool {
        // Nothing outside of the tree is walked, by a link neither.
        let real = |p: &Path| std::fs::canonicalize(p).ok();
        if real(&self.dir.join(dir)).zip(real(&self.dir)).is_none_or(|(dir, root)| !dir.starts_with(root)) {
            return true;
        }
        // A file that git ignores is in no list, and rustc reads it.
        let disk = Dir::new_in(&self.dir.join(dir), &self.dir);
        let mut listed = disk.paths().iter().filter_map(|p| Some(dir.join(p.strip_prefix(disk.root()).ok()?)));
        self.store.omits(self, dir)
            || listed.any(|p| p.extension().is_some_and(|e| e == "rs") && !self.store.has(&p))
            || disk.ignored(|p| p.strip_prefix(disk.root()).is_ok_and(|p| self.store.link(&dir.join(p)).is_some()))
    }
    fn below(&self, dir: &Path) -> Listing {
        let listing = self.store.below(dir);
        // A link to nothing is no directory, for cargo too.
        if listing.outside.is_empty() || self.dir.join(dir).is_dir() { listing } else { Listing::default() }
    }
    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        let (real, ()) = self.store.get(path)?;
        std::fs::read(self.dir.join(real)).ok()
    }
    fn link_to(&self, path: &Path) -> Option<PathBuf> {
        std::fs::read_link(self.dir.join(path)).ok()
    }
}
