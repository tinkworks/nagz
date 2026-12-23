//! Findings kept by the hash of the bytes and the configuration that produced them.
//!
//! A file whose bytes and lint levels are the same gets its earlier findings without a parse. The
//! key has no path in it, so a moved file and a copy hit too, and so does another branch's: the
//! store can be shared by every checkout of a repository.

use crate::modtree::Summary;
use crate::outline::Outline;
use crate::syntax::uses::mentions::Scan;
use crate::{Config, Finding};
use ring::digest;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

/// Bumped when a lint's answer changes without its name or the configuration changing.
const ALGORITHM: u32 = 37;

/// SHA-256 of `head` then `bytes`, in hex.
fn hex(head: &[u8], bytes: &[u8]) -> String {
    let mut ctx = digest::Context::new(&digest::SHA256);
    ctx.update(head);
    ctx.update(bytes);
    let mut hex = String::with_capacity(64);
    for byte in ctx.finish().as_ref() {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Findings by key.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cache {
    entries: BTreeMap<String, Vec<Finding>>,
    /// Module-tree summaries, by the hash of the file's bytes alone.
    #[serde(default)]
    modules: BTreeMap<String, Summary>,
    /// File outlines, by the hash of the file's bytes alone.
    #[serde(default)]
    outlines: BTreeMap<String, Outline>,
    /// Which names of a crate's `async fn`s a file uses as a value, by the hash of the file's bytes and that of the names.
    #[serde(default)]
    scans: BTreeMap<String, BTreeMap<String, Scan>>,
}

/// For how many sets of names a file's scans are kept: the crates of a package ask for one set, and two packages may load the same file.
const MOST_SCANS: usize = 4;

impl Cache {
    /// The key of `bytes` under `config`: SHA-256, in hex.
    #[must_use]
    pub fn key(config: &Config, bytes: &[u8]) -> String {
        Cache::key_from(config, &Cache::bytes_key(bytes))
    }

    /// [`Cache::key`] from the file's [`Cache::bytes_key`], so a file is hashed once.
    #[must_use]
    pub fn key_from(config: &Config, bytes_key: &str) -> String {
        hex(format!("nagz {ALGORITHM} {}\n{config:?}\n{bytes_key}", env!("CARGO_PKG_VERSION")).as_bytes(), &[])
    }

    /// The findings kept under `key`.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&[Finding]> {
        self.entries.get(key).map(Vec::as_slice)
    }

    /// Keep `findings` under `key`.
    pub fn insert(&mut self, key: String, findings: Vec<Finding>) {
        self.entries.insert(key, findings);
    }

    /// The key of `bytes` alone, for what doesn't depend on the levels: a module summary.
    #[must_use]
    pub fn bytes_key(bytes: &[u8]) -> String {
        hex(format!("nagz {ALGORITHM} {}\n", env!("CARGO_PKG_VERSION")).as_bytes(), bytes)
    }

    /// The key of a set of names, for [`Cache::scan`].
    pub(crate) fn names_key(names: &BTreeSet<String>) -> String {
        let all: Vec<&str> = names.iter().map(String::as_str).collect();
        hex(&[], all.join("\n").as_bytes()).split_off(48)
    }

    /// The module summary kept under `key`.
    #[must_use]
    pub fn summary(&self, key: &str) -> Option<&Summary> {
        self.modules.get(key)
    }

    /// Keep a module summary under `key`.
    pub fn insert_summary(&mut self, key: String, summary: Summary) {
        self.modules.insert(key, summary);
    }

    /// The outline kept under `key`.
    pub(crate) fn outline(&self, key: &str) -> Option<&Outline> {
        self.outlines.get(key)
    }

    /// Keep a file's outline under `key`.
    pub(crate) fn insert_outline(&mut self, key: String, outline: Outline) {
        self.outlines.insert(key, outline);
    }

    /// What the file under `key` says of the names with the hash `of`.
    pub(crate) fn scan(&self, key: &str, of: &str) -> Option<&Scan> {
        self.scans.get(key)?.get(of)
    }

    /// Keep what a file says of the names with the hash `of`. A set of names that changed leaves its old answers behind, so
    /// they go when there are too many.
    pub(crate) fn insert_scan(&mut self, key: String, of: String, scan: Scan) {
        let scans = self.scans.entry(key).or_default();
        if scans.len() >= MOST_SCANS {
            scans.clear();
        }
        scans.insert(of, scan);
    }

    /// The scans, by file and by names.
    #[cfg(test)]
    pub(crate) fn scans(&mut self) -> &mut BTreeMap<String, BTreeMap<String, Scan>> {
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

    /// Read a cache written by [`Cache::to_bytes`]. Bytes that aren't one give an empty cache: a
    /// cache is never a reason to fail.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Cache {
        serde_json::from_slice(bytes).unwrap_or_default()
    }

    /// The cache as bytes to store.
    ///
    /// # Panics
    /// Never: the types serialize.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("a map of strings to findings serializes")
    }
}

#[cfg(test)]
mod tests {
    use super::{ALGORITHM, Cache};
    use crate::summarize;

    /// What the cache keeps of a file is pinned to `ALGORITHM`: a change to it that keeps the number would make a cache of
    /// the build before answer for this one. 9035ffca and 57a40aa6 kept 17 for two summaries of an inline `cfg_attr` path.
    #[test]
    fn a_summary_of_another_shape_has_another_algorithm() {
        let text =
            "#![cfg(unix)]\n#[cfg_attr(unix, path = \"v\")]\nmod a {\n    #[cfg(test)]\n    mod b;\n}\n#[path = \"c.rs\"]\npub mod c;\n";
        let summary = serde_json::to_string(&summarize(text)).expect("a summary serializes");
        assert_eq!((ALGORITHM, summary.as_str()), (37, PINNED), "raise ALGORITHM, then pin the new summary");
    }

    /// Two builds of nagz may take turns with one cache, and the older one drops what it doesn't know.
    #[test]
    fn a_cache_that_lost_what_a_macro_loads_is_none() {
        let mut cache = Cache::default();
        cache.insert_summary("k".into(), summarize("m! { mod a; }\ninclude!(concat!(env!(\"OUT_DIR\"), \"/a.rs\"));\n"));
        for field in ["in_macros", "made"] {
            let mut kept: serde_json::Value = serde_json::from_slice(&cache.to_bytes()).expect("JSON");
            assert_eq!(Cache::from_bytes(kept.to_string().as_bytes()), cache);
            let lost = kept["modules"]["k"].as_object_mut().expect("a summary").remove(field).expect("the field");
            assert_eq!(lost.as_array().map(Vec::len), Some(1), "{field}");
            assert_eq!(Cache::from_bytes(kept.to_string().as_bytes()), Cache::default(), "{field}");
        }
    }

    const PINNED: &str = concat!(
        r#"{"inner":{"attrs":[],"test":false,"test_code":false},"cfgs":["unix"],"mods":[{"inline":["a"],"inline_paths":["v"],"name":"b","path":null,"cfg_paths":[],"above":{"attrs":[],"test":true,"test_code":true},"public":false,"macro_use":false,"cfgs":["unix","test"],"open":false,"hidden":false},"#,
        r#"{"inline":["a"],"inline_paths":[],"name":"b","path":null,"cfg_paths":[],"above":{"attrs":[],"test":true,"test_code":true},"public":false,"macro_use":false,"cfgs":["not(unix)","test"],"open":false,"hidden":false},"#,
        r#"{"inline":[],"inline_paths":[],"name":"c","path":"c.rs","cfg_paths":[],"above":{"attrs":[],"test":false,"test_code":false},"public":true,"macro_use":false,"cfgs":[],"open":true,"hidden":false}],"in_macros":[],"made":[],"macros":{"open":[],"by_attribute":[],"exported":false,"others":false},"has_rules":false}"#,
    );
}
