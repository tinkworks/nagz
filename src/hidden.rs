//! The files that a crate may have and its walk ([`crate::krate`]) doesn't load, because a macro writes their `mod`:
//! `cfg_rt! { pub mod runtime; }`, `modules!(a b)` with a `mod $name;` in it, a proc macro that lists a directory.
//!
//! What a macro writes isn't known, so this goes by the files: one beside the crate's that no crate loads may be one of
//! its modules, and so may one that another crate loads when a word of the macros is its name. A lint that asks whether any code
//! of the crate does something reads these too, and says nothing where they can't be told.

use crate::files::Files;
use crate::krate::Crate;
use crate::outline::{Item, may_have_path};
use std::collections::{BTreeSet, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The files that the macros of `krate` may load, or `None` when they may be anywhere: a macro has an `include!`, a
/// `path = ..` or the `mod` of a file that isn't there. `loaded` says which files a crate of the tree loads,
/// and `tests` whether code that only tests have counts.
pub(crate) fn files(
    krate: &Crate<'_>,
    tests: bool,
    files: &dyn Files,
    loaded: &dyn Fn(&Path) -> bool,
    read: &dyn Fn(&Path) -> Option<String>,
) -> Option<BTreeSet<PathBuf>> {
    let mut words: HashSet<&str> = HashSet::new();
    let (mut called, mut anywhere, mut writes) = (false, false, false);
    for m in krate.modules.iter().filter(|m| tests || !m.attrs.test) {
        for item in m.items {
            match item {
                Item::Macro { words: all, mods, paths, .. } => {
                    called = true;
                    let there = |name: &String| files.has(&m.dir.join(format!("{name}.rs"))) || files.has(&m.dir.join(name).join("mod.rs"));
                    anywhere |= *paths || all.iter().any(|w| w == "include") || !mods.iter().all(there);
                    words.extend(all.iter().map(String::as_str));
                }
                Item::MacroDef { in_use, mods, paths, .. } => {
                    anywhere |= paths;
                    writes |= mods;
                    words.extend(in_use.iter().map(String::as_str));
                }
                _ => {}
            }
        }
    }
    // A macro that is called in a body can't load a file: rustc refuses that.
    if !called {
        return Some(BTreeSet::new());
    }
    if anywhere {
        return None;
    }
    let own: HashSet<&Path> = krate.modules.iter().map(|m| m.file).collect();
    let dirs: BTreeSet<&Path> = own.iter().filter_map(|f| f.parent()).collect();
    let mut hidden = BTreeSet::new();
    // The paths are sorted, so those in a directory are together: a crate looks at its own, and not at the whole tree's.
    let outermost = dirs.iter().filter(|d| !d.ancestors().skip(1).any(|a| dirs.contains(a)));
    let beside = outermost.flat_map(|dir| {
        let from = files.paths().partition_point(|p| p.as_path() < *dir);
        files.paths()[from..].iter().take_while(move |p| p.starts_with(dir))
    });
    for path in beside.filter(|p| p.extension().is_some_and(|e| e == "rs")) {
        // A word of a macro names the module, or one that it is in.
        let named = || path.ancestors().any(|p| p.file_stem().and_then(OsStr::to_str).is_some_and(|n| words.contains(n)));
        if own.contains(path.as_path()) || (loaded(path) && !named()) {
            continue;
        }
        // One that names its modules' files itself may load one from anywhere.
        if read(path).is_none_or(|text| may_have_path(&text)) {
            return None;
        }
        hidden.insert(path.clone());
    }
    // A `mod $name;` of a file that isn't here.
    (!writes || !hidden.is_empty()).then_some(hidden)
}
