//! The file that `--cache` names: read at the start of a run, replaced at its end.
//!
//! Other runs may have the same file. A run holds the file's lock while it writes, reads the file again if it changed, and adds
//! what it used itself; then a new file takes the old one's place in one step, so nobody reads half of one. The only file it ever
//! replaces is a cache of nagz, and the only one it ever deletes is the new file, when that couldn't be finished.

use crate::cache::{Cache, Limits};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// How long a run waits for the others that write the file. One takes milliseconds; one that is stopped may keep it for ever.
const WAIT: Duration = Duration::from_secs(2);

/// A cache's file, as it was read.
#[derive(Debug)]
pub struct CacheFile {
    path: PathBuf,
    read: Vec<u8>,
}

impl CacheFile {
    /// Read `path`. A file that isn't there, can't be read or isn't a cache gives an empty cache: [`CacheFile::save`] says what is
    /// wrong with it.
    #[must_use]
    pub fn load(path: &Path) -> (CacheFile, Cache) {
        let read = if path.is_file() { std::fs::read(path).unwrap_or_default() } else { Vec::new() };
        let cache = Cache::from_bytes(&read);
        (CacheFile { path: path.to_path_buf(), read }, cache)
    }

    /// Write what the run used and made, without the sets that `limits` drop at `now`; nothing when the file is good as it is.
    /// Gives the length of what was written.
    ///
    /// # Errors
    /// The file can't be written, isn't a cache of nagz, or another process keeps it locked. It is as it was then.
    pub fn save(&self, cache: Cache, limits: &Limits, now: SystemTime) -> io::Result<Option<u64>> {
        if !self.read.is_empty() && !cache.is_due(limits, now) {
            return Ok(None);
        }
        let (mut file, path) = locked(&self.path)?;
        let mut there = Vec::new();
        file.read_to_end(&mut there)?;
        if !Cache::is_one(&there) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "it is there and isn't a cache of nagz; delete it or name another file",
            ));
        }
        let bytes = if there == self.read {
            cache.to_bytes_within(limits, now)
        } else {
            let mut newer = Cache::from_bytes(&there);
            newer.absorb(cache);
            newer.to_bytes_within(limits, now)
        };
        replace(&path, &file, &bytes)?;
        Ok(Some(bytes.len() as u64))
    }
}

/// The file at `path`, made if it isn't there, locked against other runs, with its path without symbolic links.
fn locked(path: &Path) -> io::Result<(File, PathBuf)> {
    let started = Instant::now();
    loop {
        // Before it is opened: that waits for ever on a pipe.
        if std::fs::metadata(path).is_ok_and(|m| !m.is_file()) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "it isn't a regular file"));
        }
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
        let there = std::fs::canonicalize(path)?;
        match file.try_lock() {
            // Without a lock, as on some network file systems, two runs may still lose what one of them found, never more.
            Ok(()) | Err(TryLockError::Error(_)) if is_at(&file, &there) => return Ok((file, there)),
            // Another run replaced it between the two steps.
            Ok(()) | Err(TryLockError::Error(_)) => {}
            Err(TryLockError::WouldBlock) => {
                #[expect(clippy::disallowed_methods, reason = "a file's lock has no wait with a limit")]
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        if started.elapsed() > WAIT {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "another process keeps it locked"));
        }
    }
}

/// Whether `file` is the one at `path` still.
#[cfg(unix)]
fn is_at(file: &File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    matches!((file.metadata(), std::fs::metadata(path)), (Ok(a), Ok(b)) if (a.dev(), a.ino()) == (b.dev(), b.ino()))
}

#[cfg(not(unix))]
fn is_at(_: &File, path: &Path) -> bool {
    path.is_file()
}

/// Put a file with `bytes` and the permissions of `old` in the place of `path`.
fn replace(path: &Path, old: &File, bytes: &[u8]) -> io::Result<()> {
    let (new, mut file) = new_beside(path)?;
    let done = old
        .metadata()
        .and_then(|m| file.set_permissions(m.permissions()))
        .and_then(|()| file.write_all(bytes))
        .and_then(|()| std::fs::rename(&new, path));
    if done.is_err() {
        // Ours: `new_beside` made it, and it hasn't moved.
        let _ = std::fs::remove_file(&new);
    }
    done
}

/// A new file in the directory of `path`, under a name that nothing had.
fn new_beside(path: &Path) -> io::Result<(PathBuf, File)> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut n = 0;
    loop {
        let new = path.with_file_name(format!(".{name}.{}-{n}.tmp", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&new) {
            // A run that was killed left one, and had this one's process number.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && n < 100 => n += 1,
            made => return made.map(|file| (new, file)),
        }
    }
}
