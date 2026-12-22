//! The texts of a crate's files for the lints that ask the whole crate, and what earlier runs found in them.
//!
//! A run has read the files of its packages already, so they come from memory, and what an unchanged file says of the same
//! names comes from the cache: a run after an edit scans the files that changed.

use crate::Cache;
use crate::crate_lints::Source;
use crate::files::{Files, normalize};
use crate::syntax::uses::mentions::{Scan, scan};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

/// Names that a crate's files are searched for.
pub(crate) struct Wanted<'a> {
    names: BTreeSet<&'a str>,
    /// The hash of `names`.
    key: String,
}

impl<'a> Wanted<'a> {
    pub(crate) fn new(names: BTreeSet<&'a str>) -> Wanted<'a> {
        let key = Cache::names_key(&names);
        Wanted { names, key }
    }
}

pub(crate) struct Texts<'a> {
    files: &'a dyn Files,
    /// The files that this run has read, and the cache; none for a file that is linted by itself.
    known: Option<(&'a HashMap<&'a Path, &'a Source<'a>>, &'a Cache)>,
    /// The scans that the cache hasn't: the file's key, the names' and the answer.
    new: RefCell<Vec<(String, String, Scan)>>,
}

impl<'a> Texts<'a> {
    pub(crate) fn new(files: &'a dyn Files, known: Option<(&'a HashMap<&'a Path, &'a Source<'a>>, &'a Cache)>) -> Texts<'a> {
        Texts { files, known, new: RefCell::default() }
    }

    fn source(&self, path: &Path) -> Option<(&'a Source<'a>, &'a Cache)> {
        let (sources, cache) = self.known?;
        Some((*sources.get(path)?, cache))
    }

    /// The text of the file `path`; `None` when it can't be read or isn't UTF-8.
    pub(crate) fn read(&self, path: &Path) -> Option<String> {
        match self.source(path) {
            Some((source, _)) => std::str::from_utf8(source.bytes).ok().map(String::from),
            None => self.files.text(&normalize(path, self.files)),
        }
    }

    /// What the file `path` says of `wanted`; `None` when it can't be read or isn't UTF-8.
    pub(crate) fn scan(&self, path: &Path, wanted: &Wanted<'_>) -> Option<Scan> {
        let Some((source, cache)) = self.source(path) else { return Some(scan(&self.read(path)?, &wanted.names)) };
        if let Some(found) = cache.scan(source.key, &wanted.key) {
            return Some(found.clone());
        }
        let found = scan(std::str::from_utf8(source.bytes).ok()?, &wanted.names);
        self.new.borrow_mut().push((source.key.to_string(), wanted.key.clone(), found.clone()));
        Some(found)
    }

    /// The scans that the cache hasn't.
    pub(crate) fn new_scans(self) -> Vec<(String, String, Scan)> {
        self.new.into_inner()
    }
}
