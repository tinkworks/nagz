//! The texts of a crate's files for the lints that ask the whole crate, and what earlier runs found in them.
//!
//! A run has read the files of its packages already, so they come from memory, and what an unchanged file says of the same
//! names comes from the cache: a run after an edit scans the files that changed.

use crate::Cache;
use crate::crate_lints::Source;
use crate::files::{Files, normalize};
use crate::hidden::Beside;
use crate::syntax::uses::mentions::{Scan, scan};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

/// Names that a package's files are searched for.
pub(crate) struct Wanted {
    names: BTreeSet<String>,
    /// The hash of `names`.
    key: String,
}

impl Wanted {
    pub(crate) fn new(names: BTreeSet<String>) -> Wanted {
        let key = Cache::names_key(&names);
        Wanted { names, key }
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.names.contains(name)
    }
}

/// Which names some of a directory's files may use as a value; `None` when that can't be told.
type Named = Arc<Option<HashSet<String>>>;

/// Those of each directory and names' key, each found once.
type NamedByDir = HashMap<(PathBuf, String), Arc<OnceLock<Named>>>;

pub(crate) struct Texts<'a> {
    files: &'a dyn Files,
    /// The files that this run has read, and the cache; none for a file that is linted by itself.
    known: Option<(&'a HashMap<&'a Path, &'a Source<'a>>, &'a Cache)>,
    /// The scans that the cache hasn't, by the file's key and the names'.
    new: Mutex<HashMap<(&'a str, String), Scan>>,
    /// What [`Texts::scan_all`] found, by the directory and the names' key.
    dirs: Mutex<NamedByDir>,
}

fn open<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<'a> Texts<'a> {
    pub(crate) fn new(files: &'a dyn Files, known: Option<(&'a HashMap<&'a Path, &'a Source<'a>>, &'a Cache)>) -> Texts<'a> {
        Texts { files, known, new: Mutex::default(), dirs: Mutex::default() }
    }

    fn source(&self, path: &Path) -> Option<(&'a Source<'a>, &'a Cache)> {
        let (sources, cache) = self.known?;
        Some((*sources.get(path)?, cache))
    }

    /// The text of the file `path`; `None` when it can't be read or isn't UTF-8.
    pub(crate) fn read(&self, path: &Path) -> Option<Cow<'a, str>> {
        match self.source(path) {
            Some((source, _)) => std::str::from_utf8(source.bytes).ok().map(Cow::Borrowed),
            None => self.files.text(&normalize(path, self.files)).map(Cow::Owned),
        }
    }

    /// What the file `path` says of `wanted`; `None` when it can't be read or isn't UTF-8.
    pub(crate) fn scan(&self, path: &Path, wanted: &Wanted) -> Option<Scan> {
        let Some((source, cache)) = self.source(path) else { return Some(scan(&self.read(path)?, &wanted.names)) };
        if let Some(found) = cache.scan(source.key, &wanted.key) {
            return Some(found.clone());
        }
        let key = (source.key, wanted.key.clone());
        if let Some(found) = open(&self.new).get(&key) {
            return Some(found.clone());
        }
        let found = scan(std::str::from_utf8(source.bytes).ok()?, &wanted.names);
        open(&self.new).insert(key, found.clone());
        Some(found)
    }

    /// [`Texts::scan`] for a question that is asked once: the cache isn't told, which keeps the answers to a few.
    pub(crate) fn scan_once(&self, path: &Path, wanted: &Wanted) -> Option<Scan> {
        Some(scan(&self.read(path)?, &wanted.names))
    }

    /// The names that `files` may use as a value, or `None` when one can't be read or has an `include!`, whose file may name
    /// anything.
    pub(crate) fn scan_each<'p>(&self, files: impl IntoIterator<Item = &'p Path>, wanted: &Wanted) -> Option<HashSet<String>> {
        let mut named = HashSet::new();
        for file in files {
            let Scan { named: more, includes, .. } = self.scan(file, wanted)?;
            if includes {
                return None;
            }
            named.extend(more);
        }
        Some(named)
    }

    /// [`Texts::scan_each`] of the files in a directory, once for all the crates that ask.
    pub(crate) fn scan_all(&self, beside: &Beside, wanted: &Wanted) -> Named {
        let of_dir = open(&self.dirs).entry((beside.dir.clone(), wanted.key.clone())).or_default().clone();
        of_dir.get_or_init(|| Arc::new(self.scan_each(beside.files.iter().map(PathBuf::as_path), wanted))).clone()
    }

    /// The scans that the cache hasn't: the file's key, the names' and the answer.
    pub(crate) fn new_scans(&self) -> Vec<(String, String, Scan)> {
        std::mem::take(&mut *open(&self.new)).into_iter().map(|((key, of), scan)| (key.to_string(), of, scan)).collect()
    }
}
