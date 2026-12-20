//! Lint levels, read from the `[workspace.lints]` and `[lints]` tables of a `Cargo.toml`.

use crate::Lint;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What a lint does when it fires.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Allow,
    Warn,
    Deny,
    /// Like deny, and a nearer `#[allow]` can't lower it.
    Forbid,
}

impl Level {
    fn parse(word: &str) -> Option<Level> {
        match word {
            "allow" => Some(Level::Allow),
            "warn" => Some(Level::Warn),
            "deny" => Some(Level::Deny),
            "forbid" => Some(Level::Forbid),
            _ => None,
        }
    }

    /// The word clippy prints before a finding.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Level::Allow => "allow",
            Level::Warn => "warning",
            Level::Deny | Level::Forbid => "error",
        }
    }
}

/// Which lints run, at what level, and the `clippy.toml` options the ported lints read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    levels: BTreeMap<Lint, Level>,
    /// `too-many-arguments-threshold` in clippy.toml.
    pub too_many_arguments_threshold: usize,
    /// `type-complexity-threshold` in clippy.toml.
    pub type_complexity_threshold: u64,
    /// `allow-unwrap-in-tests` in clippy.toml: `unwrap_used` is silent in test code.
    pub allow_unwrap_in_tests: bool,
    /// `allow-dbg-in-tests` in clippy.toml: `dbg_macro` is silent in test code.
    pub allow_dbg_in_tests: bool,
    /// `check-private-items` in clippy.toml: `missing_safety_doc` looks at what the crate doesn't export too.
    pub check_private_items: bool,
    /// `standard-macro-braces` in clippy.toml: macros and their opening delimiter, for `nonstandard_macro_braces`.
    pub macro_braces: Vec<(String, char)>,
    /// `msrv` in clippy.toml is before Rust 1.17, the first that elides the `'static` of a constant.
    pub elides_no_static: bool,
    /// The crate root's level attributes (`#![warn(..)]`, `#![cfg_attr(test, allow(..))]`), in order, for every file
    /// of the crate: a lint, its level, and whether it holds only in test code.
    crate_levels: Vec<(Lint, Level, bool)>,
    /// Lints that warn wherever they fire, whatever a manifest or an attribute says: rustc's `--force-warn`.
    pub force_warn: Vec<Lint>,
}

impl Default for Config {
    /// Clippy's defaults for the ported lints: the ones in its default groups warn, the
    /// restriction lints are off, and rustc's lint against unsafe code is off.
    fn default() -> Config {
        let levels = Lint::ALL.iter().map(|&l| (l, l.default_level())).collect();
        Config {
            levels,
            too_many_arguments_threshold: 7,
            type_complexity_threshold: 250,
            allow_unwrap_in_tests: false,
            allow_dbg_in_tests: false,
            check_private_items: false,
            macro_braces: Vec::new(),
            elides_no_static: false,
            crate_levels: Vec::new(),
            force_warn: Vec::new(),
        }
    }
}

/// Whether the Rust `version` ("1.16" or "1.16.0") is before 1.`minor`.
pub(crate) fn is_before(version: &str, minor: u32) -> bool {
    let mut parts = version.split('.').map(str::parse::<u32>);
    parts.next() == Some(Ok(1)) && parts.next().is_some_and(|m| m.is_ok_and(|m| m < minor))
}

impl Config {
    /// The level of `lint`.
    #[must_use]
    pub fn level(&self, lint: Lint) -> Level {
        self.levels.get(&lint).copied().unwrap_or(Level::Allow)
    }

    /// Set the level of `lint`.
    pub fn set(&mut self, lint: Lint, level: Level) {
        self.levels.insert(lint, level);
    }

    /// Take the crate root's level attributes (`#![allow(..)]`, `#![warn(..)]`, `#![cfg_attr(test, allow(..))]`) as
    /// applying to every file of the crate: a file doesn't see the root's attributes by itself.
    pub fn allow_from_crate_root(&mut self, root_source: &str) {
        self.crate_levels.extend(crate::source::crate_levels(root_source));
    }

    /// This without the levels [`Config::allow_from_crate_root`] added: what a walk from a crate's root, which reads
    /// that root's attributes itself, starts from.
    pub(crate) fn without_crate_root(&self) -> Config {
        Config { crate_levels: Vec::new(), ..self.clone() }
    }

    /// The level of `lint` at a place, from the manifest's level through the crate root's attributes and then
    /// `attrs`, the attribute texts above the place, outermost first (as [`crate::modtree::attr_text`] gives them).
    /// The innermost attribute naming the lint or one of its groups decides, as rustc does, except that nothing
    /// lowers `forbid`. `test` says the place is test code, where `cfg_attr(test, ..)` applies.
    pub(crate) fn level_at<'a>(&self, lint: Lint, test: bool, attrs: impl Iterator<Item = &'a str>) -> Level {
        if self.force_warn.contains(&lint) {
            return Level::Warn;
        }
        let mut level = self.level(lint);
        let mut set = |next: Level| {
            if level != Level::Forbid {
                level = next;
            }
        };
        for &(l, next, test_only) in &self.crate_levels {
            if l == lint && (test || !test_only) {
                set(next);
            }
        }
        for text in attrs {
            if let Some(next) = crate::source::text_level(text, lint, test) {
                set(next);
            }
        }
        level
    }

    /// Apply a `clippy.toml`: the thresholds and `allow-*-in-tests` options the ported lints read. Other keys are
    /// clippy's business and ignored.
    ///
    /// # Errors
    /// The file isn't TOML, or a key this reads has the wrong type.
    pub fn apply_clippy_toml(&mut self, text: &str) -> Result<(), String> {
        let doc: toml::Table = text.parse().map_err(|e| format!("clippy.toml: {e}"))?;
        let int = |key: &str| -> Result<Option<u64>, String> {
            doc.get(key)
                .map(|v| v.as_integer().and_then(|i| u64::try_from(i).ok()).ok_or_else(|| format!("clippy.toml: {key} is not a count")))
                .transpose()
        };
        let flag = |key: &str| -> Result<Option<bool>, String> {
            doc.get(key).map(|v| v.as_bool().ok_or_else(|| format!("clippy.toml: {key} is not true or false"))).transpose()
        };
        if let Some(n) = int("too-many-arguments-threshold")? {
            self.too_many_arguments_threshold = usize::try_from(n).unwrap_or(usize::MAX);
        }
        if let Some(n) = int("type-complexity-threshold")? {
            self.type_complexity_threshold = n;
        }
        if let Some(b) = flag("allow-unwrap-in-tests")? {
            self.allow_unwrap_in_tests = b;
        }
        if let Some(b) = flag("allow-dbg-in-tests")? {
            self.allow_dbg_in_tests = b;
        }
        if let Some(b) = flag("check-private-items")? {
            self.check_private_items = b;
        }
        for entry in doc.get("standard-macro-braces").and_then(toml::Value::as_array).into_iter().flatten() {
            let text = |key: &str| entry.get(key).and_then(toml::Value::as_str);
            if let (Some(name), Some(brace)) = (text("name"), text("brace").and_then(|b| b.chars().next())) {
                self.macro_braces.push((name.to_string(), brace));
            }
        }
        if let Some(version) = doc.get("msrv").and_then(toml::Value::as_str) {
            self.elides_no_static = is_before(version, 17);
        }
        Ok(())
    }

    /// Apply the lint tables of one manifest on top of `self`: `[workspace.lints.*]` when
    /// `workspace` is true (the root), else `[lints.*]`, which `workspace = true` hands to the
    /// root's. A lint this tool doesn't port is ignored; a malformed entry is an error naming it.
    ///
    /// # Errors
    /// The manifest isn't TOML, or a lint's level isn't `allow`, `warn`, `deny` or `forbid`.
    pub fn apply_manifest(&mut self, text: &str, workspace: bool) -> Result<(), String> {
        let doc: toml::Table = text.parse().map_err(|e| format!("manifest: {e}"))?;
        let root = if workspace { doc.get("workspace").and_then(toml::Value::as_table) } else { Some(&doc) };
        let Some(lints) = root.and_then(|r| r.get("lints")).and_then(toml::Value::as_table) else {
            return Ok(());
        };
        // Cargo passes the entries lowest `priority` first, by name within a priority; a group's name sets every
        // lint in it.
        let mut entries = Vec::new();
        for (tool, prefix) in [("rust", ""), ("clippy", "clippy::")] {
            let Some(table) = lints.get(tool).and_then(toml::Value::as_table) else { continue };
            for (name, value) in table {
                let (word, priority) = match value {
                    toml::Value::String(s) => (s.as_str(), 0),
                    toml::Value::Table(t) => (
                        t.get("level").and_then(toml::Value::as_str).unwrap_or(""),
                        t.get("priority").and_then(toml::Value::as_integer).unwrap_or(0),
                    ),
                    _ => ("", 0),
                };
                let level = Level::parse(word).ok_or_else(|| format!("lint {tool}::{name}: level {word:?}"))?;
                entries.push((priority, format!("{prefix}{name}"), level));
            }
        }
        entries.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        for (_, name, level) in entries {
            for &lint in Lint::ALL {
                if lint.name() == name || lint.groups().contains(&name.as_str()) {
                    self.set(lint, level);
                }
            }
        }
        Ok(())
    }
}
