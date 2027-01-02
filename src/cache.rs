//! Findings kept by the hash of the bytes and the configuration that produced them.
//!
//! A file whose bytes and lint levels are the same gets its earlier findings without a parse. The
//! key has no path in it, so a moved file and a copy hit too, and so does another branch's: the
//! store can be shared by every checkout of a repository.
//!
//! As bytes, it is a line that names the format, then sets. A set is what one run used last under one key: the version of
//! nagz, [`ALGORITHM`] and the lint levels (`files` for what the levels don't decide). Its line has the key, when it was used
//! (seconds since 1970) and its length; its JSON follows. The sets of another nagz are never parsed, only carried or dropped.
//! Sets are dropped ([`Limits`]) as the bytes are made, so nothing goes that the run at hand still asks for.

use crate::expansion::{Given, HandedOn};
use crate::modtree::{Summary, plain};
use crate::outline::Outline;
use crate::source::ByShared;
use crate::syntax::uses::mentions::Scan;
use crate::{Config, Finding, nesting};
use ra_ap_syntax::{AstNode, GreenNode, SourceFile, SyntaxNode};
use ring::digest;
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, SystemTime};

/// Bumped when a lint's answer changes without its name or the configuration changing.
const ALGORITHM: u32 = 180;

/// SHA-256 of `head` then `bytes`, in hex.
fn hex(head: &[u8], bytes: &[u8]) -> String {
    let mut ctx = digest::Context::new(&digest::SHA256);
    ctx.update(head);
    ctx.update(bytes);
    let mut hex = String::with_capacity(64);
    for byte in ctx.finish().as_ref() {
        hex.extend([byte >> 4, byte & 15].map(|digit| char::from(b"0123456789abcdef"[usize::from(digit)])));
    }
    hex
}

/// How the bytes of every format of the cache begin, but the first's, which was one JSON object. Its number and a line's end follow.
const MAGIC: &[u8] = b"nagz-cache ";
/// How the bytes of this format begin.
const HEADER: &[u8] = b"nagz-cache 2\n";

/// How many characters of a finding's key say which levels it was made at.
const LEVELS: usize = 16;

/// Which sets go when a cache is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// A set that no run has used for this long goes, unless it is the newest of its key.
    pub max_age: Duration,
    /// While the cache takes more bytes than this, the least recently used set goes, the newest of its key too. What the run at hand used
    /// stays, whatever it takes.
    pub max_bytes: u64,
}

impl Default for Limits {
    /// 14 days and 32 MiB, few enough for a run to read them all.
    fn default() -> Limits {
        Limits { max_age: Duration::from_hours(14 * 24), max_bytes: 32 << 20 }
    }
}

impl Limits {
    /// How old, in seconds, a set's record of its last use may get while runs use it: a run that adds nothing then needn't write the
    /// file. At most a day.
    fn slack(&self) -> u64 {
        (self.max_age.as_secs() / 14).min(24 * 60 * 60)
    }

    /// Which of `sets` go at `now`. Those used at `now` are the run's own.
    fn dropped(&self, sets: &[SetLine<'_>], now: u64) -> Vec<bool> {
        let mut newest: HashMap<&str, u64> = HashMap::new();
        for set in sets {
            let used = newest.entry(set.key).or_default();
            *used = set.used.max(*used);
        }
        // The record may be behind the last use by the slack, and a set must not go early for it.
        let oldest = now.saturating_sub(self.max_age.as_secs().saturating_add(self.slack()));
        let mut gone: Vec<bool> = sets.iter().map(|s| s.used < oldest && newest.get(s.key) != Some(&s.used)).collect();
        let held: u64 = sets.iter().zip(&gone).filter(|(_, gone)| !**gone).map(|(s, _)| s.size()).sum();
        let mut total = held + HEADER.len() as u64;
        let mut by_use: Vec<usize> = (0..sets.len()).filter(|&i| !gone[i] && sets[i].used < now).collect();
        by_use.sort_by_key(|&i| (sets[i].used, sets[i].key));
        for i in by_use {
            if total <= self.max_bytes {
                break;
            }
            gone[i] = true;
            total -= sets[i].size();
        }
        gone
    }
}

/// `now` as the cache writes it.
fn seconds(now: SystemTime) -> u64 {
    now.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// A set, as [`Limits`] see it.
struct SetLine<'a> {
    key: &'a str,
    used: u64,
    len: usize,
}

impl SetLine<'_> {
    /// The line of the set, before its JSON.
    fn text(&self) -> String {
        format!("{} {} {}\n", self.key, self.used, self.len)
    }

    /// How many bytes the set takes, its line too.
    fn size(&self) -> u64 {
        (self.text().len() as u64).saturating_add(self.len as u64)
    }
}

/// Something kept, with its last use.
#[derive(Debug, Default)]
struct Kept<T> {
    value: T,
    /// When a run last used it, as its set said; 0 for what this run made.
    used: u64,
    /// This run used or made it.
    now: AtomicBool,
}

impl<T> Kept<T> {
    fn new(value: T) -> Kept<T> {
        Kept { value, used: 0, now: AtomicBool::new(true) }
    }

    /// The value, as used by this run.
    fn touch(&self) -> &T {
        if !self.now.load(Ordering::Relaxed) {
            self.now.store(true, Ordering::Relaxed);
        }
        &self.value
    }

    fn is_touched(&self) -> bool {
        self.now.load(Ordering::Relaxed)
    }

    /// When it was used, if the run is at `now`. A time that hasn't come yet, from a clock that was wrong, is the past from here on.
    fn used_at(&self, now: u64) -> u64 {
        if self.is_touched() { now } else { past(self.used, now) }
    }
}

/// `used`, or the second before `now` if it isn't before that.
fn past(used: u64, now: u64) -> u64 {
    used.min(now.saturating_sub(1))
}

impl<T: Clone> Clone for Kept<T> {
    fn clone(&self) -> Kept<T> {
        Kept { value: self.value.clone(), used: self.used, now: AtomicBool::new(self.is_touched()) }
    }
}

impl<T: PartialEq> PartialEq for Kept<T> {
    fn eq(&self, other: &Kept<T>) -> bool {
        self.value == other.value
    }
}

impl<T: Eq> Eq for Kept<T> {}

impl<T> Deref for Kept<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> DerefMut for Kept<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.value
    }
}

/// A summary, with what a caller of the library that asks for it gets.
#[derive(Clone, Debug)]
struct Module {
    summary: Summary,
    whole: OnceLock<Box<plain::Summary>>,
}

impl Module {
    fn of(summary: Summary) -> Module {
        Module { summary, whole: OnceLock::new() }
    }
}

impl PartialEq for Module {
    fn eq(&self, other: &Module) -> bool {
        self.summary == other.summary
    }
}

impl Eq for Module {}

/// Findings by key. Two caches that hold the same are equal, whenever it was used.
#[derive(Clone, Debug, Default)]
pub struct Cache {
    entries: BTreeMap<String, Kept<Vec<Finding>>>,
    /// What files have by the macros of others, by their keys with those macros.
    shared: BTreeMap<String, Kept<Vec<ByShared>>>,
    /// Module-tree summaries, by the hash of the file's bytes alone.
    modules: BTreeMap<String, Kept<Module>>,
    /// File outlines, by the hash of the file's bytes alone.
    outlines: BTreeMap<String, Kept<Outline>>,
    /// Which names of a crate's `async fn`s a file uses as a value, by the hash of the file's bytes and that of the names.
    scans: BTreeMap<String, Kept<BTreeMap<String, Scan>>>,
    /// The sets of other versions of nagz, as they were read.
    others: Vec<Other>,
    /// The lines of all the sets that were read: key, last use and length.
    lines: Vec<(String, u64, usize)>,
    /// Something was added since the cache was read.
    added: bool,
    /// The trees of the files that were parsed, where more than one run has the cache in turn: by the hash of a file's bytes and its
    /// edition. No cache is written with them.
    trees: Option<Arc<Mutex<Trees>>>,
}

type Trees = HashMap<(String, u16), GreenNode>;

impl PartialEq for Cache {
    fn eq(&self, other: &Cache) -> bool {
        (&self.entries, &self.shared, &self.modules, &self.outlines, &self.scans, &self.others)
            == (&other.entries, &other.shared, &other.modules, &other.outlines, &other.scans, &other.others)
    }
}

impl Eq for Cache {}

/// A set of another nagz.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Other {
    key: String,
    used: u64,
    json: Vec<u8>,
}

/// A set to read.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Set {
    entries: BTreeMap<String, Vec<Finding>>,
    shared: BTreeMap<String, Vec<ByShared>>,
    modules: BTreeMap<String, Summary>,
    outlines: BTreeMap<String, Outline>,
    scans: BTreeMap<String, BTreeMap<String, Scan>>,
}

/// A set to write: [`Set`] with what it holds borrowed.
#[derive(Default, Serialize)]
struct SetOf<'a> {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    entries: BTreeMap<&'a str, &'a Vec<Finding>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    shared: BTreeMap<&'a str, &'a Vec<ByShared>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    modules: BTreeMap<&'a str, &'a Summary>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    outlines: BTreeMap<&'a str, &'a Outline>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    scans: BTreeMap<&'a str, &'a BTreeMap<String, Scan>>,
}

/// The first format, to tell a cache of that nagz from a file that is something else.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct First {
    entries: BTreeMap<String, Vec<IgnoredAny>>,
    modules: Option<BTreeMap<String, serde_json::Value>>,
    #[serde(default)]
    outlines: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    scans: BTreeMap<String, serde_json::Value>,
}

impl First {
    /// Whether nagz made it: every key begins with a hash, and without a key it has the other maps.
    fn is_ours(&self) -> bool {
        let hashed = |key: &String| key.get(..64).is_some_and(|hash| hash.bytes().all(|b| b.is_ascii_hexdigit()));
        let others = self.modules.iter().flatten().chain(&self.outlines).chain(&self.scans);
        self.entries.keys().chain(others.map(|(key, _)| key)).all(hashed) && (!self.entries.is_empty() || self.modules.is_some())
    }
}

/// How the keys of this nagz's sets begin.
fn own() -> String {
    format!("{}/{ALGORITHM}/", env!("CARGO_PKG_VERSION"))
}

/// The key of the set that the findings under `key` are in, after [`own`].
fn levels_of(key: &str) -> &str {
    key.get(..LEVELS).filter(|l| l.bytes().all(|b| b.is_ascii_hexdigit())).unwrap_or("other")
}

/// The sets in `bytes`: key, last use and JSON. What follows a line that isn't a set's is left out.
fn sets(bytes: &[u8]) -> Vec<(&str, u64, &[u8])> {
    let mut out = Vec::new();
    let Some(mut rest) = bytes.strip_prefix(HEADER) else { return out };
    loop {
        let set = rest.iter().position(|b| *b == b'\n').and_then(|end| {
            let mut line = std::str::from_utf8(&rest[..end]).ok()?.split(' ');
            let (key, used, len) = (line.next()?, line.next()?.parse().ok()?, line.next()?.parse().ok()?);
            let (json, after) = rest[end + 1..].split_at_checked(len)?;
            line.next().is_none().then_some(((key, used, json), after))
        });
        let Some((set, after)) = set else { return out };
        out.push(set);
        rest = after;
    }
}

/// For how many sets of names a file's scans are kept: the crates of a package ask for one set, and two packages may load the same file.
const MOST_SCANS: usize = 4;

impl Cache {
    /// Keep the trees of the files that are parsed from now on, until [`Cache::forget_trees`].
    pub(crate) fn keep_trees(&mut self) {
        self.trees = Some(Arc::default());
    }

    pub(crate) fn forget_trees(&mut self) {
        self.trees = None;
    }

    /// The tree of the file with the text `text`, whose [`Cache::bytes_key`] is `bytes_key`, in the edition `year`: parsed once for all
    /// the runs that keep trees.
    pub(crate) fn tree(&self, text: &str, bytes_key: &str, year: u16) -> Option<SourceFile> {
        let Some(trees) = &self.trees else { return nesting::tree_in(text, year) };
        let key = (bytes_key.to_string(), year);
        let held = trees.lock().unwrap_or_else(PoisonError::into_inner).get(&key).cloned();
        if let Some(green) = held {
            return SourceFile::cast(SyntaxNode::new_root(green));
        }
        let file = nesting::tree_in(text, year)?;
        trees.lock().unwrap_or_else(PoisonError::into_inner).insert(key, file.syntax().green().to_owned());
        Some(file)
    }

    /// The key of `bytes` under `config`, in hex: the start of the SHA-256 of `config`, then that of both.
    #[must_use]
    pub fn key(config: &Config, bytes: &[u8]) -> String {
        Cache::key_from(config, &Cache::bytes_key(bytes))
    }

    /// [`Cache::key`] from the file's [`Cache::bytes_key`], so a file is hashed once.
    #[must_use]
    pub fn key_from(config: &Config, bytes_key: &str) -> String {
        Cache::key_under(&Cache::config_key(config), bytes_key)
    }

    /// The part of [`Cache::key_from`] that is the same for every file under `config`. Its text is tens of kilobytes, so a
    /// run asks for it once for each configuration.
    pub(crate) fn config_key(config: &Config) -> String {
        // A `cfg_attr` for a target sets a level where clippy runs.
        let here = [std::env::consts::OS, std::env::consts::ARCH];
        hex(format!("{here:?}{config:?}").as_bytes(), &[])
    }

    /// [`Cache::key_from`] from the [`Cache::config_key`] of the configuration.
    pub(crate) fn key_under(config_key: &str, bytes_key: &str) -> String {
        let of_file = hex(format!("nagz {ALGORITHM} {}\n{config_key}\n{bytes_key}", env!("CARGO_PKG_VERSION")).as_bytes(), &[]);
        config_key[..LEVELS].to_owned() + &of_file
    }

    /// The findings kept under `key`.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&[Finding]> {
        self.entries.get(key).map(|kept| kept.touch().as_slice())
    }

    /// Keep `findings` under `key`.
    pub fn insert(&mut self, key: String, findings: Vec<Finding>) {
        self.added = true;
        self.entries.insert(key, Kept::new(findings));
    }

    /// What the file under `key` has by the macros of others, which the key names too.
    pub(crate) fn shared(&self, key: &str) -> Option<&[ByShared]> {
        self.shared.get(key).map(|kept| kept.touch().as_slice())
    }

    /// Keep what [`Cache::shared`] gives.
    pub(crate) fn insert_shared(&mut self, key: String, found: Vec<ByShared>) {
        self.added = true;
        self.shared.insert(key, Kept::new(found));
    }

    /// `key`, a file's, with a hash of the macros of others that it may call, and with `libraries`, the hash of what it may call of those. Most
    /// files have no macro of others, and that needs no hash.
    pub(crate) fn key_with(key: &str, given: &[Given<'_>], libraries: &str) -> String {
        if given.is_empty() {
            return format!("{key}{libraries}");
        }
        let levels = key.get(..LEVELS).unwrap_or_default().to_owned();
        levels + &hex(format!("{key}{libraries}\n{given:?}").as_bytes(), &[])
    }

    /// The key of `bytes` alone, for what doesn't depend on the levels: a module summary.
    #[must_use]
    pub fn bytes_key(bytes: &[u8]) -> String {
        hex(format!("nagz {ALGORITHM} {}\n", env!("CARGO_PKG_VERSION")).as_bytes(), bytes)
    }

    /// The key of the summary of the file under the [`Cache::bytes_key`] `key`, read in the edition `year`, with what its calls of the
    /// macros of others write.
    pub(crate) fn written_key(key: &str, year: u16, (given, handed): (&[Given<'_>], &[HandedOn])) -> String {
        hex(format!("{key} {year}\n{given:?}{handed:?}").as_bytes(), &[])
    }

    /// The key of a set of names, for [`Cache::scan`].
    pub(crate) fn names_key(names: &BTreeSet<String>) -> String {
        let all: Vec<&str> = names.iter().map(String::as_str).collect();
        hex(&[], all.join("\n").as_bytes()).split_off(48)
    }

    /// The module summary kept under `key`.
    #[must_use]
    pub fn summary(&self, key: &str) -> Option<&plain::Summary> {
        self.modules.get(key).map(|kept| {
            let kept = kept.touch();
            kept.whole.get_or_init(|| Box::new(kept.summary.clone().into())).as_ref()
        })
    }

    /// Keep a module summary under `key`, unless it is [cut](plain::Summary::cut): that one has to be made, and said, again.
    pub fn insert_summary(&mut self, key: String, summary: plain::Summary) {
        self.keep_summary(key, summary.into());
    }

    /// [`Cache::summary`], for the crate itself.
    pub(crate) fn kept_summary(&self, key: &str) -> Option<&Summary> {
        self.modules.get(key).map(|kept| &kept.touch().summary)
    }

    /// [`Cache::insert_summary`], for the crate itself. One that can't be kept is made again by each run.
    pub(crate) fn keep_summary(&mut self, key: String, summary: Summary) {
        if summary.can_be_kept() {
            self.added = true;
            self.modules.insert(key, Kept::new(Module::of(summary)));
        }
    }

    /// The outline kept under `key`.
    pub(crate) fn outline(&self, key: &str) -> Option<&Outline> {
        self.outlines.get(key).map(Kept::touch)
    }

    /// Keep a file's outline under `key`, unless it nests too deep to be read back.
    pub(crate) fn insert_outline(&mut self, key: String, outline: Outline) {
        if !outline.can_be_kept() {
            return;
        }
        self.added = true;
        self.outlines.insert(key, Kept::new(outline));
    }

    /// What the file under `key` says of the names with the hash `of`.
    pub(crate) fn scan(&self, key: &str, of: &str) -> Option<&Scan> {
        let kept = self.scans.get(key)?;
        let scan = kept.get(of)?;
        kept.touch();
        Some(scan)
    }

    /// Keep what a file says of the names with the hash `of`. A set of names that changed leaves its old answers behind, so
    /// they go when there are too many.
    pub(crate) fn insert_scan(&mut self, key: String, of: String, scan: Scan) {
        self.added = true;
        let scans = self.scans.entry(key).or_default();
        scans.touch();
        if scans.len() >= MOST_SCANS {
            scans.clear();
        }
        scans.insert(of, scan);
    }

    /// The scans, by file and by names.
    #[cfg(test)]
    pub(crate) fn scans(&mut self) -> &mut BTreeMap<String, impl DerefMut<Target = BTreeMap<String, Scan>>> {
        &mut self.scans
    }

    /// How many entries it holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether it holds none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether `bytes` are a cache of some version of nagz, and not a file that somebody else made: only that may be replaced. An empty
    /// file is one.
    pub(crate) fn is_one(bytes: &[u8]) -> bool {
        let numbered = |rest: &[u8]| {
            let end = rest.iter().position(|b| !b.is_ascii_digit());
            end.is_some_and(|end| end > 0 && rest[end] == b'\n')
        };
        bytes.is_empty()
            || bytes.strip_prefix(MAGIC).is_some_and(numbered)
            || serde_json::from_slice::<First>(bytes).is_ok_and(|first| first.is_ours())
    }

    /// Read a cache written by [`Cache::to_bytes`]. Bytes that aren't one give an empty cache, and a set that can't be read is left
    /// out: a cache is never a reason to fail.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Cache {
        fn put<T>(all: &mut BTreeMap<String, Kept<T>>, more: BTreeMap<String, T>, used: u64) {
            for (key, value) in more {
                // Of two sets with the same thing, the later use counts.
                if all.get(&key).is_none_or(|kept| kept.used < used) {
                    all.insert(key, Kept { value, used, now: AtomicBool::new(false) });
                }
            }
        }
        let own = own();
        let mut cache = Cache::default();
        for (key, used, json) in sets(bytes) {
            cache.lines.push((key.to_owned(), used, json.len()));
            if !key.starts_with(&own) {
                cache.others.push(Other { key: key.to_owned(), used, json: json.to_vec() });
            } else if let Ok(set) = serde_json::from_slice::<Set>(json) {
                put(&mut cache.entries, set.entries, used);
                put(&mut cache.shared, set.shared, used);
                put(&mut cache.modules, set.modules.into_iter().map(|(key, summary)| (key, Module::of(summary))).collect(), used);
                put(&mut cache.outlines, set.outlines, used);
                put(&mut cache.scans, set.scans, used);
            }
        }
        cache
    }

    /// The cache as bytes to store, with every set.
    ///
    /// # Panics
    /// Never: the types serialize.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        self.to_bytes_within(&Limits { max_age: Duration::MAX, max_bytes: u64::MAX }, SystemTime::now())
    }

    /// The cache as bytes to store at the time `now`, without the sets that `limits` drop. The cache itself keeps them.
    ///
    /// # Panics
    /// Never: the types serialize.
    #[must_use]
    pub fn to_bytes_within(&self, limits: &Limits, now: SystemTime) -> Vec<u8> {
        let now = seconds(now);
        let own = own();
        let mut mine: BTreeMap<(&str, u64), SetOf<'_>> = BTreeMap::new();
        for (key, kept) in &self.entries {
            mine.entry((levels_of(key), kept.used_at(now))).or_default().entries.insert(key, kept);
        }
        for (key, kept) in &self.shared {
            mine.entry((levels_of(key), kept.used_at(now))).or_default().shared.insert(key, kept);
        }
        for (key, kept) in &self.modules {
            mine.entry(("files", kept.used_at(now))).or_default().modules.insert(key, &kept.summary);
        }
        for (key, kept) in &self.outlines {
            mine.entry(("files", kept.used_at(now))).or_default().outlines.insert(key, kept);
        }
        for (key, kept) in &self.scans {
            mine.entry(("files", kept.used_at(now))).or_default().scans.insert(key, kept);
        }
        let mine: Vec<(String, u64, Vec<u8>)> = mine
            .into_iter()
            .map(|((key, used), set)| (format!("{own}{key}"), used, serde_json::to_vec(&set).expect("maps of strings serialize")))
            .collect();
        let mut all: Vec<(&str, u64, &[u8])> = mine.iter().map(|(key, used, json)| (key.as_str(), *used, json.as_slice())).collect();
        all.extend(self.others.iter().map(|o| (o.key.as_str(), past(o.used, now), o.json.as_slice())));
        let lines: Vec<SetLine<'_>> = all.iter().map(|&(key, used, json)| SetLine { key, used, len: json.len() }).collect();
        let mut out = HEADER.to_vec();
        for ((line, (_, _, json)), gone) in lines.iter().zip(&all).zip(limits.dropped(&lines, now)) {
            if !gone {
                out.extend_from_slice(line.text().as_bytes());
                out.extend_from_slice(json);
            }
        }
        out
    }

    /// Whether the bytes that this cache was read from should be replaced at `now`: the run added something, its use of a set should be
    /// recorded, or a set should go. A run that is answered from the cache mostly needs none of it.
    pub(crate) fn is_due(&self, limits: &Limits, now: SystemTime) -> bool {
        fn stale<T>(all: &BTreeMap<String, Kept<T>>, before: u64, now: u64) -> bool {
            all.values().any(|kept| kept.is_touched() && !(before..=now).contains(&kept.used))
        }
        /// Say that the sets with what the run used were used `now`.
        fn mark<'a, T>(all: &'a BTreeMap<String, Kept<T>>, set: impl Fn(&'a str) -> &'a str, used: &mut HashSet<(&'a str, u64)>) {
            used.extend(all.iter().filter(|(_, kept)| kept.is_touched()).map(|(key, kept)| (set(key), kept.used)));
        }
        let now = seconds(now);
        let before = now.saturating_sub(limits.slack());
        let mut lines: Vec<SetLine<'_>> = self.lines.iter().map(|(key, used, len)| SetLine { key, used: *used, len: *len }).collect();
        if self.added
            || stale(&self.entries, before, now)
            || stale(&self.shared, before, now)
            || stale(&self.modules, before, now)
            || stale(&self.outlines, before, now)
            || stale(&self.scans, before, now)
        {
            return true;
        }
        if !limits.dropped(&lines, now).contains(&true) {
            return false;
        }
        // Perhaps only what this run used, which stays: a run that is over the limit by itself would write the file every time.
        let (own, mut used) = (own(), HashSet::new());
        mark(&self.entries, levels_of, &mut used);
        mark(&self.shared, levels_of, &mut used);
        mark(&self.modules, |_| "files", &mut used);
        mark(&self.outlines, |_| "files", &mut used);
        mark(&self.scans, |_| "files", &mut used);
        for line in &mut lines {
            if line.key.strip_prefix(&own).is_some_and(|key| used.contains(&(key, line.used))) {
                line.used = now;
            }
        }
        limits.dropped(&lines, now).contains(&true)
    }

    /// Put what `run` used or made in this cache, which another process wrote in the meantime.
    pub(crate) fn absorb(&mut self, run: Cache) {
        fn put<T>(all: &mut BTreeMap<String, Kept<T>>, run: BTreeMap<String, Kept<T>>) {
            all.extend(run.into_iter().filter(|(_, kept)| kept.is_touched()));
        }
        put(&mut self.entries, run.entries);
        put(&mut self.shared, run.shared);
        put(&mut self.modules, run.modules);
        put(&mut self.outlines, run.outlines);
        for (key, mut kept) in run.scans.into_iter().filter(|(_, kept)| kept.is_touched()) {
            // The two runs may have asked for the names of two crates.
            for (of, scan) in self.scans.remove(&key).map_or_default(|there| there.value) {
                if kept.len() < MOST_SCANS {
                    kept.entry(of).or_insert(scan);
                }
            }
            self.scans.insert(key, kept);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ALGORITHM, Cache, HEADER, Limits};
    use crate::outline::{Outline, outline};
    use crate::summarize;
    use crate::syntax::uses::mentions::Scan;
    use ra_ap_syntax::AstNode;
    use std::time::{Duration, SystemTime};

    /// What the cache keeps of a file is pinned to `ALGORITHM`: a change to it that keeps the number would make a cache of
    /// the build before answer for this one. 9035ffca and 57a40aa6 kept 17 for two summaries of an inline `cfg_attr` path.
    #[test]
    fn a_file_is_parsed_once_while_trees_are_kept() {
        let mut cache = Cache::default();
        let tree = |cache: &Cache, text: &str, year: u16| cache.tree(text, "key", year).map(|file| file.syntax().text().to_string());
        assert_eq!(tree(&cache, "fn a() {}", 2024).as_deref(), Some("fn a() {}"));
        assert_eq!(tree(&cache, "fn b() {}", 2024).as_deref(), Some("fn b() {}"));
        cache.keep_trees();
        assert_eq!(tree(&cache, "fn a() {}", 2024).as_deref(), Some("fn a() {}"));
        // By its key: what is parsed again would be the other text.
        assert_eq!(tree(&cache, "fn b() {}", 2024).as_deref(), Some("fn a() {}"));
        assert_eq!(tree(&cache, "fn b() {}", 2021).as_deref(), Some("fn b() {}"));
        cache.forget_trees();
        assert_eq!(tree(&cache, "fn b() {}", 2024).as_deref(), Some("fn b() {}"));
    }

    #[test]
    fn a_summary_of_another_shape_has_another_algorithm() {
        let text =
            "#![cfg(unix)]\n#[cfg_attr(unix, path = \"v\")]\nmod a {\n    #[cfg(test)]\n    mod b;\n}\n#[path = \"c.rs\"]\npub mod c;\n";
        let summary = serde_json::to_string(&summarize(text)).expect("a summary serializes");
        assert_eq!((ALGORITHM, summary.as_str()), (180, PINNED), "raise ALGORITHM, then pin the new summary");
    }

    /// As [`a_summary_of_another_shape_has_another_algorithm`], for what the crate's pass reads: #254 added the place of a module's odd name
    /// under the number that main had taken for something else, and an outline of main's hid the finding.
    #[test]
    fn an_outline_of_another_shape_has_another_algorithm() {
        let outline = serde_json::to_string(&outline("mod oddName;\n", 2024)).expect("an outline serializes");
        assert_eq!((ALGORITHM, outline.as_str()), (180, PINNED_OUTLINE), "raise ALGORITHM, then pin the new outline");
    }

    /// The day `n` of the tests' clock.
    fn day(n: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_hours(24 * (20_000 + n))
    }

    /// A run on `day` that has `bytes` for a cache, asks for the findings under `keys` and adds those that aren't there.
    fn run(bytes: &[u8], keys: &[&str], limits: &Limits, on: u64) -> Vec<u8> {
        let mut cache = Cache::from_bytes(bytes);
        for key in keys {
            if cache.get(key).is_none() {
                cache.insert((*key).to_owned(), Vec::new());
            }
        }
        if cache.is_due(limits, day(on)) { cache.to_bytes_within(limits, day(on)) } else { bytes.to_vec() }
    }

    fn keys(bytes: &[u8]) -> Vec<String> {
        Cache::from_bytes(bytes).entries.into_keys().collect()
    }

    const A1: &str = "aaaaaaaaaaaaaaaa-1";
    const A2: &str = "aaaaaaaaaaaaaaaa-2";
    const B1: &str = "bbbbbbbbbbbbbbbb-1";
    const C1: &str = "cccccccccccccccc-1";

    #[test]
    fn what_no_run_uses_goes_after_the_limit_and_not_before() {
        let limits = Limits::default();
        let both = run(&[], &[A1, A2], &limits, 0);
        let edited = run(&both, &[A1], &limits, 2);
        assert_eq!(keys(&edited), [A1, A2]);
        // 14 days, and the day that the record may be behind.
        assert_eq!(keys(&run(&edited, &[A1], &limits, 15)), [A1, A2]);
        assert_eq!(keys(&run(&edited, &[A1], &limits, 16)), [A1]);
        // Used on the way, it stays.
        let used = run(&edited, &[A2], &limits, 10);
        assert_eq!(keys(&run(&used, &[A1], &limits, 16)), [A1, A2]);
    }

    #[test]
    fn the_newest_set_of_other_levels_stays_until_the_size_limit() {
        let limits = Limits::default();
        let one = run(&[], &[B1], &limits, 0);
        let two = run(&one, &[A1], &limits, 100);
        assert_eq!(keys(&two), [A1, B1]);
        let small = Limits { max_bytes: 120, ..limits };
        assert_eq!(keys(&run(&two, &[A1], &small, 100)), [A1], "the least recently used one goes first");
        // Of two that no longer fit, the one used first.
        let three = run(&run(&two, &[C1], &limits, 101), &[A2], &limits, 102);
        let sizes = Limits { max_bytes: 280, ..limits };
        assert_eq!(keys(&run(&three, &[A2], &sizes, 103)), [A1, A2, C1]);
        // What a run uses stays, however little may.
        let none = Limits { max_age: Duration::ZERO, max_bytes: 0 };
        assert_eq!(keys(&run(&two, &[A1, B1], &none, 200)), [A1, B1]);
    }

    #[test]
    fn a_run_answered_from_the_cache_writes_once_a_day() {
        let limits = Limits::default();
        let bytes = run(&[], &[A1], &limits, 0);
        let mut cache = Cache::from_bytes(&bytes);
        assert!(cache.get(A1).is_some());
        assert!(!cache.is_due(&limits, day(0) + Duration::from_hours(23)));
        assert!(cache.is_due(&limits, day(0) + Duration::from_hours(25)));
        cache.insert(A2.to_owned(), Vec::new());
        assert!(cache.is_due(&limits, day(0)));
    }

    type Make = fn(&mut Cache);
    type Ask = fn(&Cache) -> bool;

    /// An outline that the parser of JSON has no levels for isn't kept: it would lose what is in its set beside it.
    #[test]
    fn an_outline_of_any_depth_leaves_its_set_readable() {
        let ways = [("pub mod a { ", "pub unsafe fn f() {}", 32), ("fn f() { ", "impl A { pub unsafe fn f() {} }", 16)];
        for (opens, inside, most) in ways {
            for times in 1..=60 {
                let text = format!("{}{inside}{}", opens.repeat(times), "}".repeat(times));
                let deep = outline(&text, 2024);
                let mut cache = Cache::default();
                cache.insert_outline("beside".into(), Outline::default());
                cache.insert_outline("deep".into(), deep.clone());
                let read = Cache::from_bytes(&cache.to_bytes());
                assert!(read.outline("beside").is_some(), "{opens} {times} times");
                assert!(read.outline("deep") == (times <= most).then_some(&deep), "{opens} {times} times");
            }
        }
    }

    /// What a run used stays although it is over the limit, so the next run has no reason to write it again.
    #[test]
    fn a_run_over_the_limit_by_itself_writes_once() {
        let limits = Limits { max_bytes: 0, ..Limits::default() };
        let later = day(0) + Duration::from_mins(1);
        // Each kind alone: together, one would speak for the others of its set.
        let kinds: [(Make, Ask); 4] = [
            (|c| c.insert(A1.to_owned(), Vec::new()), |c| c.get(A1).is_some()),
            (|c| c.insert_summary("m".into(), summarize("mod a;\n")), |c| c.summary("m").is_some()),
            (|c| c.insert_outline("o".into(), Outline::default()), |c| c.outline("o").is_some()),
            (|c| c.insert_scan("s".into(), "f".into(), Scan::default()), |c| c.scan("s", "f").is_some()),
        ];
        for (i, (make, ask)) in kinds.into_iter().enumerate() {
            let mut first = Cache::default();
            make(&mut first);
            let cache = Cache::from_bytes(&first.to_bytes_within(&limits, day(0)));
            assert!(ask(&cache), "{i}");
            assert!(!cache.is_due(&limits, later), "{i}");
            assert!(cache.is_due(&limits, day(2)), "{i}: its use is still recorded");
        }
        let bytes = run(&[], &[A1], &limits, 0);
        let other = [bytes.as_slice(), format!("0.0.9/1/files {} 2\n{{}}", super::seconds(day(0))).as_bytes()].concat();
        let cache = Cache::from_bytes(&other);
        assert!(cache.get(A1).is_some());
        assert!(cache.is_due(&limits, later), "another set can go");
    }

    #[test]
    fn the_limit_counts_the_lines_of_the_sets_too() {
        let limits = Limits { max_bytes: 1000, ..Limits::default() };
        let used = super::seconds(day(0));
        let empty: String = (0..100).map(|i| format!("0.0.9/1/{i} {used} 0\n")).collect();
        let bytes = run(&[HEADER, empty.as_bytes()].concat(), &[A1], &limits, 1);
        assert!(bytes.len() <= 1000 && bytes.len() > 900, "{}", bytes.len());
    }

    /// Two crates with the same file ask it for different names.
    #[test]
    fn absorbing_a_run_keeps_the_scans_for_other_names() {
        let with = |names: &[&str]| {
            let mut cache = Cache::default();
            for of in names {
                cache.insert_scan("a".into(), (*of).to_owned(), Scan::default());
            }
            cache
        };
        let mut one = with(&["f"]);
        one.absorb(with(&["g"]));
        assert!(one.scan("a", "f").is_some() && one.scan("a", "g").is_some());
        one.absorb(with(&["h", "i", "j"]));
        assert_eq!(one.scans["a"].len(), super::MOST_SCANS);
        assert!(["h", "i", "j"].iter().all(|of| one.scan("a", of).is_some()), "the run's own come first");
    }

    /// The set of another nagz is carried as it is, byte for byte, and goes by the same rules.
    #[test]
    fn a_set_of_another_version_is_carried_and_dropped_unread() {
        let limits = Limits::default();
        let used = |n| super::seconds(day(n));
        let (old, new) = (format!("0.0.9/1/files {} 9\nnot JSON\n", used(0)), format!("0.0.9/1/files {} 5\nnewer", used(1)));
        let bytes = [HEADER, old.as_bytes(), new.as_bytes()].concat();
        let has = |bytes: &[u8], set: &str| bytes.windows(set.len()).any(|w| w == set.as_bytes());
        let kept = run(&bytes, &[A1], &limits, 14);
        assert!(has(&kept, &old) && has(&kept, &new));
        let later = run(&kept, &[A1], &limits, 30);
        assert!(!has(&later, &old) && has(&later, &new), "the newest of its key stays");
        assert!(!has(&run(&later, &[A1], &Limits { max_bytes: 0, ..limits }, 30), &new));
    }

    /// A clock that was years ahead once must not keep a set for years.
    #[test]
    fn a_set_from_the_future_ages_from_now_on() {
        let limits = Limits::default();
        let ahead = run(&run(&[], &[A1, A2], &limits, 9000), &[A1], &limits, 0);
        assert_eq!(keys(&ahead), [A1, A2]);
        assert_eq!(keys(&run(&ahead, &[A1], &limits, 16)), [A1]);
    }

    #[test]
    fn absorbing_a_run_adds_what_it_used_and_not_what_it_only_read() {
        let limits = Limits::default();
        let (bytes, now) = (run(&[], &[A1, A2], &limits, 0), day(1));
        let mut mine = Cache::from_bytes(&bytes);
        assert!(mine.get(A1).is_some());
        mine.insert(B1.to_owned(), Vec::new());
        let mut theirs = Cache::default();
        theirs.absorb(mine);
        assert_eq!(keys(&theirs.to_bytes_within(&limits, now)), [A1, B1]);
    }

    #[test]
    fn a_cut_or_strange_file_gives_what_is_whole_and_no_panic() {
        let limits = Limits::default();
        let bytes = run(&run(&[], &[A1], &limits, 0), &[B1], &limits, 1);
        assert_eq!(keys(&bytes), [A1, B1]);
        for end in 0..bytes.len() {
            let some = keys(&bytes[..end]);
            assert!(some.is_empty() || some.len() == 1, "{end}: {some:?}");
        }
        for line in ["x 1 18446744073709551615\n{}", "x 1 -1\n{}", "x 1\n{}", "x 1 2 3\n{}", "x 18446744073709551616 2\n{}"] {
            assert!(Cache::from_bytes(&[HEADER, line.as_bytes()].concat()).others.is_empty(), "{line}");
        }
    }

    #[test]
    fn only_a_cache_of_nagz_is_taken_for_one() {
        let hash = "0".repeat(64);
        let first = format!(r#"{{"entries":{{"{hash}[View]":[{{"lint":"GoneSince","line":1}}]}},"modules":{{}}}}"#);
        for ours in ["", "nagz-cache 1\nx", "nagz-cache 9\n", first.as_str(), r#"{"entries":{},"modules":{},"outlines":{},"scans":{}}"#] {
            assert!(Cache::is_one(ours.as_bytes()), "{ours}");
        }
        let stranger = first.replace(&hash, "name");
        let more = first.replace("modules", "packages");
        for other in [
            "\n",
            "fn main() {}",
            "{}",
            "[]",
            r#"{"entries":{}}"#,
            stranger.as_str(),
            more.as_str(),
            "nagz-cache",
            "nagz-cache is mine\n",
            "nagz-cache \n",
            "nagz-cache 2 notes\n",
            r#"{"entries":{},"modules":{"react":"18"}}"#,
            r#"{"entries":{},"modules":[]}"#,
            r#"{"entries":{},"modules":{},"scans":{"a":1}}"#,
        ] {
            assert!(!Cache::is_one(other.as_bytes()), "{other}");
        }
    }

    /// Two builds of nagz with one `ALGORITHM` may take turns with one cache, and the older one drops what it doesn't know.
    #[test]
    fn a_cache_that_lost_what_a_macro_loads_is_none() {
        let mut cache = Cache::default();
        cache.insert_summary("k".into(), summarize("m! { mod a; }\ninclude!(concat!(env!(\"OUT_DIR\"), \"/a.rs\"));\n"));
        let bytes = cache.to_bytes();
        let (key, used, json) = super::sets(&bytes)[0];
        let with = |json: &str| [HEADER, format!("{key} {used} {}\n{json}", json.len()).as_bytes()].concat();
        for field in ["in_macros", "made"] {
            let mut kept: serde_json::Value = serde_json::from_slice(json).expect("JSON");
            assert!(Cache::from_bytes(&with(&kept.to_string())).summary("k").is_some());
            let lost = kept["modules"]["k"].as_object_mut().expect("a summary").remove(field).expect("the field");
            assert_eq!(lost.as_array().map(Vec::len), Some(1), "{field}");
            assert!(Cache::from_bytes(&with(&kept.to_string())).summary("k").is_none(), "{field}");
        }
    }

    const PINNED: &str = concat!(
        r#"{"inner":{"attrs":["cfg(unix)"],"test":false,"test_code":false,"cfg_test":false},"cfgs":["unix"],"mods":[{"inline":["a"],"inline_paths":["v"],"name":"b","path":null,"cfg_paths":[],"above":{"attrs":[],"test":true,"test_code":true,"cfg_test":true},"own":0,"public":false,"macro_use":false,"cfgs":["unix","test"],"open":false,"hidden":false},"#,
        r#"{"inline":["a"],"inline_paths":[],"name":"b","path":null,"cfg_paths":[],"above":{"attrs":[],"test":true,"test_code":true,"cfg_test":true},"own":0,"public":false,"macro_use":false,"cfgs":["not(unix)","test"],"open":false,"hidden":false},"#,
        r#"{"inline":[],"inline_paths":[],"name":"c","path":"c.rs","cfg_paths":[],"above":{"attrs":[],"test":false,"test_code":false,"cfg_test":false},"own":0,"public":true,"macro_use":false,"cfgs":[],"open":true,"hidden":false}],"in_macros":[],"made":[],"macros":{"open":[],"by_attribute":[],"exported":false,"others":false},"loaders":{"paths":[],"names":[],"made":false,"any":false},"has_rules":false,"#,
        r#""scopes":{"macro_use":false,"items":[{"Open":{"name":"a","macro_use":false,"sure":false}},{"File":{"module":0,"end":79,"macro_use":false,"sure":false}},{"Close":{"end":81}},"#,
        r#"{"Open":{"name":"a","macro_use":false,"sure":false}},{"File":{"module":1,"end":79,"macro_use":false,"sure":false}},{"Close":{"end":81}},{"File":{"module":2,"end":109,"macro_use":false,"sure":true}}]}}"#,
    );

    const PINNED_OUTLINE: &str = r#"{"attrs":{"levels":[],"cfg":[],"hidden":false,"test":false},"items":[{"Mod":{"name":"oddName","vis":"Private","attrs":{"levels":[],"cfg":[],"hidden":false,"test":false},"start":{"line":1,"column":1},"head":{"line":1,"column":1},"odd_name":{"line":1,"column":5},"paths":[],"items":null}}]}"#;
}
