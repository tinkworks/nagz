//! Findings kept by the hash of the bytes and the configuration that produced them.
//!
//! A file whose bytes and lint levels are the same gets its earlier findings without a parse. The
//! key has no path in it, so a moved file and a copy hit too, and so does another branch's: the
//! store can be shared by every checkout of a repository.

use crate::modtree::Summary;
use crate::outline::Outline;
use crate::{Config, Finding};
use ring::digest;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// A hash of nagz's sources, `Cargo.toml` and `Cargo.lock`, which the build makes (`build.rs`): whatever could change a
/// finding changes it, and so every key. It is the same on every machine for the same files. cargo rewrites
/// `Cargo.toml` when it publishes, so a build from crates.io has another one than a build from git.
///
/// The lock is nagz's own. Where cargo picked other versions, `cargo install` without `--locked` or a program that
/// has nagz as a library, they aren't in it: such a program that keeps answers needs its own lock in their key too.
pub const FINGERPRINT: &str = env!("NAGZ_FINGERPRINT");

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
}

impl Cache {
    /// The key of `bytes` under `config`: SHA-256, in hex.
    #[must_use]
    pub fn key(config: &Config, bytes: &[u8]) -> String {
        Cache::key_from(config, &Cache::bytes_key(bytes))
    }

    /// [`Cache::key`] from the file's [`Cache::bytes_key`], so a file is hashed once.
    #[must_use]
    pub fn key_from(config: &Config, bytes_key: &str) -> String {
        hex(format!("nagz {FINGERPRINT}\n{config:?}\n{bytes_key}").as_bytes(), &[])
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
        hex(format!("nagz {FINGERPRINT}\n").as_bytes(), bytes)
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
