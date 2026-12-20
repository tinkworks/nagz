//! The two sides of a change in a git checkout: a commit's tree, read from the object store, and the working
//! tree. Paths are relative to the directory git runs in, so a subdirectory of a repository works too.

use crate::files::{Files, wanted};
use std::collections::{HashMap, HashSet};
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

/// A commit's tree under a directory, read from git's object store: nothing is checked out.
pub struct Commit {
    paths: Vec<PathBuf>,
    blobs: HashMap<PathBuf, String>,
    /// The symlinks, whose blobs are the paths they hold.
    links: HashMap<PathBuf, String>,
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
        let mut blobs = HashMap::new();
        let mut paths = Vec::new();
        let mut links = HashMap::new();
        for entry in listing.split(|&b| b == 0).filter(|e| !e.is_empty()) {
            let entry = String::from_utf8_lossy(entry);
            let Some((meta, path)) = entry.split_once('\t') else { continue };
            let mut meta = meta.split_whitespace();
            let (Some(mode), Some("blob"), Some(oid)) = (meta.next(), meta.next(), meta.next()) else { continue };
            let path = PathBuf::from(path);
            // A symlink's blob is its target's path, not Rust: no file, as `Dir` and `Worktree` have it.
            if mode == "120000" {
                links.insert(path, oid.to_string());
                continue;
            }
            if wanted(&path) {
                paths.push(path.clone());
            }
            // Any other file can be read, as from a directory: an `include_str!` names one.
            blobs.insert(path, oid.to_string());
        }
        paths.sort();
        let child = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| GitError(format!("git cat-file: {e}")))?;
        let batch = Batch::from_child(child);
        Ok(Commit { paths, blobs, links, batch: Mutex::new(batch), failed: AtomicUsize::new(0) })
    }
}

impl Commit {
    /// How many of its files git couldn't give: a base side with any is no base to subtract.
    #[must_use]
    pub fn failed(&self) -> usize {
        self.failed.load(Ordering::Relaxed)
    }

    fn blob(&self, oid: &str) -> Option<Vec<u8>> {
        let mut batch = self.batch.lock().ok()?;
        let bytes = batch.as_mut().and_then(|b| b.read(oid));
        if bytes.is_none() {
            // Out of step with git's stream or gone: no later answer can be trusted.
            *batch = None;
            self.failed.fetch_add(1, Ordering::Relaxed);
        }
        bytes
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
        &self.paths
    }
    fn has(&self, path: &Path) -> bool {
        wanted(path) && self.blobs.contains_key(path)
    }
    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        self.blob(self.blobs.get(path)?)
    }
    fn link(&self, path: &Path) -> Option<PathBuf> {
        String::from_utf8(self.blob(self.links.get(path)?)?).ok().map(PathBuf::from)
    }
}

/// The working tree under a directory: the files git tracks and the untracked ones it doesn't ignore.
pub struct Worktree {
    dir: PathBuf,
    paths: Vec<PathBuf>,
    set: HashSet<PathBuf>,
}

impl Worktree {
    /// The working tree under `dir`.
    ///
    /// # Errors
    /// When git can't list it.
    pub fn new(dir: &Path) -> Result<Worktree, GitError> {
        let listed = git(dir, &["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", "."])?;
        let mut paths: Vec<PathBuf> = nul_paths(&listed)
            .into_iter()
            .filter(|p| wanted(p) && std::fs::symlink_metadata(dir.join(p)).is_ok_and(|m| m.file_type().is_file()))
            .collect();
        paths.sort();
        paths.dedup();
        let set = paths.iter().cloned().collect();
        Ok(Worktree { dir: dir.to_path_buf(), paths, set })
    }
}

impl Files for Worktree {
    fn root(&self) -> &Path {
        Path::new("")
    }
    fn paths(&self) -> &[PathBuf] {
        &self.paths
    }
    fn has(&self, path: &Path) -> bool {
        self.set.contains(path)
    }
    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        std::fs::read(self.dir.join(path)).ok()
    }
    fn link(&self, path: &Path) -> Option<PathBuf> {
        std::fs::read_link(self.dir.join(path)).ok()
    }
}
