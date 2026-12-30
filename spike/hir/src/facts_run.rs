//! `--facts <index> build|check|update|verify`: the command line of `engine/facts.rs`, its files and its messages.
//!
//! Exit codes: 0, everything was answered; 1, `verify` found a difference; 2, the command can't be done; 3, some facts, or all
//! of them, aren't known, which stderr says.

use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::Facts;
use crate::engine::Engine;
use crate::engine::facts::change::{Red, red};
use crate::engine::facts::scripts::Inputs;
use crate::engine::facts::{self, Index, Now, store};

pub struct Run {
    root: PathBuf,
    file: PathBuf,
    what: Facts,
    now: Now,
    /// The index on disk with what of it is still true, or why it can't be used.
    old: Result<(Index, Red), String>,
    start: Instant,
}

fn say(what: &str) {
    eprintln!("nagz-hir: facts: {what}");
}

impl Run {
    pub fn new(root: &Path, file: &Path, what: Facts) -> Run {
        let start = Instant::now();
        let (texts, others) = facts::walk(root).unwrap_or_else(|e| crate::fail(&e));
        let mut key = facts::key(root, &texts, &others).unwrap_or_else(|e| crate::fail(&e));
        say(&format!("{} files read in {:.3} s", texts.len(), start.elapsed().as_secs_f64()));
        let had = if what == Facts::Build { Err("a new one is made".to_owned()) } else { load(file) };
        // The same manifests have the same path dependencies: the index knows where.
        let had = had.and_then(|old| {
            let dirs = facts::outside_of(&old.key);
            facts::outside(&mut key, dirs.iter().map(PathBuf::as_path))?;
            // A script reads other files or variables only once it is another, or one of those is.
            Inputs::of_key(&old.key).add_to(&mut key, root)?;
            Ok(old)
        });
        let mut now = Now::new(key, texts, had.as_ref().ok(), |path| std::fs::read(root.join(path)).ok());
        now.packages = others
            .iter()
            .filter_map(|p| p.strip_suffix("Cargo.toml"))
            .filter(|d| d.is_empty() || d.ends_with('/'))
            .map(str::to_owned)
            .collect();
        let old = had.and_then(|old| {
            if let Some(why) = facts::other_key(&old, &now) {
                return Err(why);
            }
            let t = Instant::now();
            let red = red(&old, &now.files, &now.includes);
            say(&format!(
                "{} of {} items unknown, {} of them edited, found in {:.3} s",
                count(&red, &now),
                items(&now),
                red.edited,
                t.elapsed().as_secs_f64()
            ));
            Ok((old, red))
        });
        Run { root: root.to_owned(), file: file.to_owned(), what, now, old, start }
    }

    /// `check`, and an `update` of nothing. Returns the exit code, if that was all.
    pub fn without_engine(&mut self) -> Option<i32> {
        if self.what != Facts::Check {
            return None;
        }
        // Fail closed: without facts nothing is said to be clean.
        let (old, red) = match &self.old {
            Ok(old) => old,
            Err(why) => {
                say(&format!("not used: {}: {why}. No type lint was checked", self.file.display()));
                return Some(3);
            }
        };
        if let Some(why) = &red.all {
            say(&format!("not used: {why}. No type lint was checked"));
            return Some(3);
        }
        let found = facts::check(old, &self.now, red);
        crate::print(&found);
        let left = facts::unanswered(old, &self.now, red);
        let answered = red.count() - left.count();
        say(&format!("{answered} of the unknown items can have no finding, by their text; {} are left", left.count()));
        // Every one of them while they can be read, by file after that.
        let few = left.count() <= 200;
        for (file, units) in &left.units {
            if !few {
                eprintln!("nagz-hir: not known: {file}: {} of {} items", units.len(), self.now.files[file].units.len());
                continue;
            }
            for &unit in units {
                let unit = &self.now.files[file].units[unit as usize];
                let line = self.now.texts[file][..unit.start as usize].matches('\n').count() + 1;
                eprintln!("nagz-hir: not known: {file}:{line} {}", unit.key);
            }
        }
        for (lint, n) in facts::lost(old, &self.now, &left) {
            say(&format!("{lint}: {n} places of the index are on items that aren't known now"));
        }
        say(&format!("checked in {:.3} s, peak RSS {}", self.start.elapsed().as_secs_f64(), crate::peak()));
        Some(if left.count() == 0 { 0 } else { 3 })
    }

    /// The engine read the files after [`Run::new`] did, and cargo writes a lockfile that wasn't there: the index is of what
    /// both saw, or there is none.
    fn as_loaded(&mut self, outside: &[PathBuf], scripts: &Inputs) -> Result<(), String> {
        let (texts, others) = facts::walk(&self.root)?;
        let mut key = facts::key(&self.root, &texts, &others)?;
        facts::outside(&mut key, outside.iter().map(PathBuf::as_path))?;
        scripts.add_to(&mut key, &self.root)?;
        if self.old.as_ref().map_or(true, |(_, red)| red.all.is_some()) {
            // A new index, maybe of scripts that read something else.
            Inputs::take_from(&mut self.now.key);
            scripts.add_to(&mut self.now.key, &self.root)?;
        }
        if self.old.is_err() {
            // Nothing has said yet where they are.
            facts::outside(&mut self.now.key, outside.iter().map(PathBuf::as_path))?;
        }
        let lock = "Cargo.lock";
        if !self.now.key.contains_key(lock)
            && let Some(written) = key.remove(lock)
        {
            self.now.key.insert(lock.to_owned(), written.clone());
            key.insert(lock.to_owned(), written);
        }
        if texts == self.now.texts && key == self.now.key { Ok(()) } else { Err("the workspace changed while it was read".into()) }
    }

    pub fn with_engine(mut self, mut engine: Engine, not_linted: &[String], outside: &[PathBuf], scripts: &Inputs) -> i32 {
        not_linted.iter().for_each(|what| eprintln!("nagz-hir: not linted: {what}"));
        if let Err(why) = self.as_loaded(outside, scripts) {
            say(&format!("not saved: {why}"));
            return 3;
        }
        let t = Instant::now();
        let (index, missing) = match &self.old {
            Ok((old, red)) if red.all.is_none() => facts::update(&mut engine, old, &self.now, red),
            Ok((_, red)) => {
                say(&format!("built anew: {}", red.all.as_deref().unwrap_or_default()));
                facts::build(&mut engine, &self.now)
            }
            Err(why) => {
                if self.what != Facts::Build {
                    say(&format!("built anew: {why}"));
                }
                facts::build(&mut engine, &self.now)
            }
        };
        let bytes = store::write(&index);
        say(&format!(
            "answered in {:.2} s with {} bodies inferred, {} KB",
            t.elapsed().as_secs_f64(),
            crate::engine::linted(),
            bytes.len() / 1024
        ));
        let mut code = 0;
        if self.what == Facts::Verify {
            let t = Instant::now();
            let (new, _) = facts::build(&mut engine, &self.now);
            let mut differ = differences(&index, &new);
            differ.extend(facts::not_silent(&new, &self.now));
            differ.iter().for_each(|d| eprintln!("nagz-hir: verify: {d}"));
            say(&format!("verified in {:.2} s: {} differences", t.elapsed().as_secs_f64(), differ.len()));
            code = i32::from(!differ.is_empty() || store::write(&new) != bytes);
        }
        missing.iter().for_each(|what| eprintln!("nagz-hir: not linted: {what}"));
        // Such an index would call clean what nothing looked at.
        if !not_linted.is_empty() || !missing.is_empty() {
            say("not saved: not everything could be linted");
            return 3;
        }
        if code == 0 {
            save(&self.file, &bytes).unwrap_or_else(|e| crate::fail(&format!("{}: {e}", self.file.display())));
        }
        say(&format!("done in {:.2} s, peak RSS {}", self.start.elapsed().as_secs_f64(), crate::peak()));
        let unknown = index.facts.values().flatten().filter(|f| !f.known).count();
        if unknown > 0 {
            say(&format!("{unknown} items have no fact: rust-analyzer panicked on them"));
        }
        if code == 0 && unknown > 0 { 3 } else { code }
    }
}

fn load(file: &Path) -> Result<Index, String> {
    let t = Instant::now();
    let bytes = std::fs::read(file).map_err(|e| e.to_string())?;
    let index = store::read(&bytes)?;
    say(&format!("index of {} KB read in {:.3} s", bytes.len() / 1024, t.elapsed().as_secs_f64()));
    Ok(index)
}

/// By a new file beside it that takes its place: a run that reads it meanwhile, or one that is stopped, has a whole one.
fn save(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut beside = file.as_os_str().to_owned();
    beside.push(format!(".{}", std::process::id()));
    let beside = PathBuf::from(beside);
    std::fs::write(&beside, bytes)?;
    std::fs::rename(&beside, file)
}

fn items(now: &Now) -> usize {
    now.files.values().map(|o| o.units.len()).sum()
}

fn count(red: &Red, now: &Now) -> usize {
    if red.all.is_some() { items(now) } else { red.count() }
}

/// The items on which two indexes of the same text disagree.
pub fn differences(a: &Index, b: &Index) -> Vec<String> {
    let mut out = Vec::new();
    let mut part = |name: &str, same: bool| out.extend((!same).then(|| format!("{name} differ")));
    part("the sources of what runs at compile time", a.always == b.always);
    part("the traits of other crates", a.external_traits == b.external_traits);
    part("the macros of other crates", a.external_macros == b.external_macros);
    part("the packages", a.packages == b.packages);
    part("the included files", a.includes == b.includes);
    part("the outlines", a.files == b.files);
    for (path, facts) in &a.facts {
        for (n, (a_fact, b_fact)) in facts.iter().zip(&b.facts[path]).enumerate() {
            if a_fact != b_fact {
                out.push(format!("{path} {}: {a_fact:?} and new {b_fact:?}", a.files[path].units[n].key));
            }
        }
    }
    out
}
