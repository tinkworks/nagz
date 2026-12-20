//! Lint levels, read from the `[workspace.lints]` and `[lints]` tables of a `Cargo.toml`.

use crate::Lint;
use crate::builds::Features;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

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

/// rustc's `warnings`: no group of lints but whatever is at warn, so it is kept apart from every lint's own level.
const WARNINGS: &str = "warnings";

/// A level that a manifest or an attribute sets, and whether it names a group rather than the lint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Set {
    pub(crate) level: Level,
    pub(crate) by_group: bool,
}

impl Set {
    /// The setting after the attribute setting `next`: nothing lowers a `forbid` of the lint by its name, and rustc
    /// only warns (`forbidden_lint_groups`) about what lowers a group's. The last of two `forbid`s is the one that says
    /// which it is.
    fn then(self, next: Set) -> Set {
        if self.level == Level::Forbid && !self.by_group && next.level != Level::Forbid { self } else { next }
    }
}

/// An entry of clippy.toml's `disallowed-methods`: a path, and what clippy says about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisallowedPath {
    /// The fully qualified path, as written.
    pub path: String,
    pub reason: Option<String>,
    pub replacement: Option<String>,
    /// `allow-invalid`: no error when the path names nothing.
    pub allow_invalid: bool,
}

impl DisallowedPath {
    /// The entries of a list of strings and tables (`{ path, reason, replacement, allow-invalid }`).
    fn list(key: &str, value: &toml::Value) -> Result<Vec<DisallowedPath>, String> {
        let bad = || format!("clippy.toml: {key} is a list of paths, or of tables with a `path`");
        let text = |t: &toml::Table, name: &str| -> Result<Option<String>, String> {
            t.get(name).map(|v| v.as_str().map(str::to_string).ok_or_else(bad)).transpose()
        };
        value
            .as_array()
            .ok_or_else(bad)?
            .iter()
            .map(|entry| match entry {
                toml::Value::String(path) => {
                    Ok(DisallowedPath { path: path.clone(), reason: None, replacement: None, allow_invalid: false })
                }
                toml::Value::Table(t) => Ok(DisallowedPath {
                    path: text(t, "path")?.ok_or_else(bad)?,
                    reason: text(t, "reason")?,
                    replacement: text(t, "replacement")?,
                    allow_invalid: t.get("allow-invalid").map(|v| v.as_bool().ok_or_else(bad)).transpose()?.unwrap_or(false),
                }),
                _ => Err(bad()),
            })
            .collect()
    }
}

/// Which lints run, at what level, and the `clippy.toml` options the ported lints read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    levels: BTreeMap<Lint, Set>,
    /// The level of `warnings` in the manifest.
    warnings: Level,
    /// `too-many-arguments-threshold` in clippy.toml.
    pub too_many_arguments_threshold: usize,
    /// `type-complexity-threshold` in clippy.toml.
    pub type_complexity_threshold: u64,
    /// `allow-unwrap-in-tests` in clippy.toml: `unwrap_used` is silent in test code.
    pub allow_unwrap_in_tests: bool,
    /// `allow-dbg-in-tests` in clippy.toml: `dbg_macro` is silent in test code.
    pub allow_dbg_in_tests: bool,
    /// `allow-print-in-tests` in clippy.toml: `print_literal`, `print_with_newline` and `println_empty_string` are silent in
    /// test code.
    pub allow_print_in_tests: bool,
    /// The minor version of the crate's `msrv` in clippy.toml, or else `rust-version` in Cargo.toml: `1.43` is 43.
    pub msrv: Option<u32>,
    /// The crate root has `#![no_std]`.
    pub no_std: bool,
    /// The package's edition: 2015 when its `Cargo.toml` has none, and 2024 for a file without one.
    pub edition: u16,
    /// The edition and `rust-version` of a root manifest's `[workspace.package]`, which a member takes with
    /// `.workspace = true`.
    workspace_package: (Option<u16>, Option<u32>),
    /// `unreadable-literal-lint-fractions` in clippy.toml: a long fraction without groups is `unreadable_literal`'s, and
    /// not compared with the groups before the point.
    pub lint_fractions: bool,
    /// `check-private-items` in clippy.toml: `missing_safety_doc` looks at what the crate doesn't export too.
    pub check_private_items: bool,
    /// `standard-macro-braces` in clippy.toml: macros and their opening delimiter, for `nonstandard_macro_braces`.
    pub macro_braces: Vec<(String, char)>,
    /// `msrv` in clippy.toml is before Rust 1.17, the first that elides the `'static` of a constant.
    pub elides_no_static: bool,
    /// `cognitive-complexity-threshold` in clippy.toml.
    pub cognitive_complexity_threshold: u64,
    /// `too-many-lines-threshold` in clippy.toml.
    pub too_many_lines_threshold: u64,
    /// `max-struct-bools` in clippy.toml.
    pub max_struct_bools: u64,
    /// `max-fn-params-bools` in clippy.toml.
    pub max_fn_params_bools: u64,
    /// `struct-field-name-threshold` in clippy.toml.
    pub struct_field_name_threshold: u64,
    /// `avoid-breaking-exported-api` in clippy.toml: a lint that would change what a crate exports is silent on it.
    pub avoid_breaking_exported_api: bool,
    /// `accept-comment-above-attributes` in clippy.toml: `undocumented_unsafe_blocks` takes a comment above the attributes.
    pub accept_comment_above_attributes: bool,
    /// `accept-comment-above-statement` in clippy.toml: `undocumented_unsafe_blocks` takes a comment above the statement.
    pub accept_comment_above_statement: bool,
    /// `lint-commented-code` in clippy.toml: `collapsible_else_if` also fires on a block that has a comment.
    pub lint_commented_code: bool,
    /// `disallowed-methods` in clippy.toml.
    pub disallowed_methods: Vec<DisallowedPath>,
    /// The crate root's level attributes (`warn(..)`, `cfg_attr(test,allow(..))`), in order, for every file of the
    /// crate.
    crate_levels: Vec<String>,
    /// The features of the package that are on.
    pub(crate) features: Features,
    /// Lints that warn wherever they fire, whatever a manifest or an attribute says: rustc's `--force-warn`.
    pub force_warn: Vec<Lint>,
    /// What is at warn is at deny, unless an attribute sets `warnings` nearer: `cargo clippy -- -D warnings`.
    pub deny_warnings: bool,
    /// The edition, the MSRV and the options of the lints of control flow and matches (`src/syntax/flow/`).
    pub(crate) flow: crate::syntax::flow::Flow,
}

impl Default for Config {
    /// Clippy's defaults for the ported lints: the ones in its default groups warn, the
    /// restriction lints are off, and rustc's lint against unsafe code is off.
    fn default() -> Config {
        let levels = Lint::ALL.iter().map(|&l| (l, Set { level: l.default_level(), by_group: false })).collect();
        Config {
            levels,
            warnings: Level::Warn,
            too_many_arguments_threshold: 7,
            type_complexity_threshold: 250,
            allow_unwrap_in_tests: false,
            allow_dbg_in_tests: false,
            allow_print_in_tests: false,
            msrv: None,
            no_std: false,
            edition: 2024,
            workspace_package: (None, None),
            lint_fractions: true,
            check_private_items: false,
            macro_braces: Vec::new(),
            elides_no_static: false,
            cognitive_complexity_threshold: 25,
            too_many_lines_threshold: 100,
            max_struct_bools: 3,
            max_fn_params_bools: 3,
            struct_field_name_threshold: 3,
            avoid_breaking_exported_api: true,
            accept_comment_above_attributes: true,
            accept_comment_above_statement: true,
            lint_commented_code: false,
            disallowed_methods: Vec::new(),
            crate_levels: Vec::new(),
            features: Features::new(),
            force_warn: Vec::new(),
            deny_warnings: false,
            flow: crate::syntax::flow::Flow::default(),
        }
    }
}

/// Whether the Rust `version` ("1.16" or "1.16.0") is before 1.`minor`.
pub(crate) fn is_before(version: &str, minor: u32) -> bool {
    let mut parts = version.split('.').map(str::parse::<u32>);
    parts.next() == Some(Ok(1)) && parts.next().is_some_and(|m| m.is_ok_and(|m| m < minor))
}

/// The minor version of the Rust `version` ("1.16" or "1.16.0"): 16.
pub(crate) fn minor_of(version: &str) -> Option<u32> {
    let mut parts = version.split('.').map(str::parse::<u32>);
    (parts.next() == Some(Ok(1))).then(|| parts.next()?.ok()).flatten()
}

/// The edition that `Cargo.toml`'s `edition` is, as a year.
fn year_of(edition: &toml::Value) -> Option<u16> {
    edition.as_str()?.parse().ok()
}

/// Whether `name` names `lint`: by itself (false) or by one of its groups (true).
fn names(lint: Lint, name: &str) -> Option<bool> {
    if name == lint.name() { Some(false) } else { lint.groups().contains(&name).then_some(true) }
}

/// Whether the attribute `text`, as [`crate::modtree::attr_text`] gives it, sets the level of a ported lint.
pub(crate) fn sets_a_level(text: &str) -> bool {
    let known = |name: &str| (name == WARNINGS || Lint::ALL.iter().any(|&l| names(l, name).is_some())).then_some(false);
    [false, true].iter().any(|&test| crate::source::text_level(text, test, &known).is_some())
}

impl Config {
    /// The level of `lint` by its name and its groups. What `warnings` makes of one at warn isn't in it.
    #[must_use]
    pub fn level(&self, lint: Lint) -> Level {
        self.levels.get(&lint).map_or(Level::Allow, |s| s.level)
    }

    /// Set the level of `lint`.
    pub fn set(&mut self, lint: Lint, level: Level) {
        self.levels.insert(lint, Set { level, by_group: false });
    }

    /// Take the crate root's level attributes (`#![allow(..)]`, `#![warn(..)]`, `#![cfg_attr(test, allow(..))]`) as
    /// applying to every file of the crate: a file doesn't see the root's attributes by itself.
    pub fn allow_from_crate_root(&mut self, root_source: &str) {
        self.crate_levels.extend(crate::source::crate_levels(root_source));
        self.no_std |= crate::source::is_no_std(root_source);
    }

    /// This without the levels [`Config::allow_from_crate_root`] added: what a walk from a crate's root, which reads
    /// that root's attributes itself, starts from.
    pub(crate) fn without_crate_root(&self) -> Config {
        Config { crate_levels: Vec::new(), ..self.clone() }
    }

    /// The level of `lint` at a place, from the manifest's level through the crate root's attributes and then
    /// `attrs`, the attribute texts above the place, outermost first (as [`crate::modtree::attr_text`] gives them). `test`
    /// says whether the build is one with `cfg(test)`, for a `cfg_attr`.
    /// The innermost attribute naming the lint or one of its groups decides, as rustc does, except that nothing
    /// lowers `forbid`. A lint that this leaves at warn then gets the level of `warnings` there, which the attributes
    /// that name it decide by themselves: `#[warn(x)]` in a crate with `#![deny(warnings)]` is at deny.
    pub(crate) fn level_at<'a>(&self, lint: Lint, test: bool, attrs: impl Iterator<Item = &'a str>) -> Level {
        if self.force_warn.contains(&lint) {
            return Level::Warn;
        }
        let mut own = self.levels.get(&lint).copied().unwrap_or(Set { level: Level::Allow, by_group: false });
        // The command line comes after the manifest, and there nothing lowers a `forbid`.
        let warnings = if self.deny_warnings { self.warnings.max(Level::Deny) } else { self.warnings };
        let mut warnings = Set { level: warnings, by_group: true };
        let mut apply = |text: &str| {
            if let Some(next) = crate::source::text_level(text, test, &|name| names(lint, name)) {
                own = own.then(next);
            }
            if let Some(next) = crate::source::text_level(text, test, &|name| (name == WARNINGS).then_some(true)) {
                warnings = warnings.then(next);
            }
        };
        self.crate_levels.iter().for_each(|text| apply(text));
        attrs.for_each(apply);
        if own.level == Level::Warn { warnings.level } else { own.level }
    }

    /// The levels that `lint` is reported at: [`Config::level_at`] in each of the `builds`, which have the code and say
    /// whether they have `cfg(test)`. clippy prints a finding for each, and `allow` is none.
    pub(crate) fn levels_at(&self, lint: Lint, builds: &[bool], attrs: &[&str]) -> BTreeSet<Level> {
        let mut texts = self.crate_levels.iter().map(String::as_str).chain(attrs.iter().copied());
        // Nothing else depends on the build.
        let differ = texts.any(|t| t.starts_with("cfg_attr("));
        let builds = if differ { builds } else { &builds[..builds.len().min(1)] };
        let levels = builds.iter().map(|&test| self.level_at(lint, test, attrs.iter().copied()));
        levels.filter(|&l| l != Level::Allow).collect()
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
        if let Some(b) = flag("allow-print-in-tests")? {
            self.allow_print_in_tests = b;
        }
        for (key, field) in [
            ("cognitive-complexity-threshold", &mut self.cognitive_complexity_threshold),
            ("too-many-lines-threshold", &mut self.too_many_lines_threshold),
            ("max-struct-bools", &mut self.max_struct_bools),
            ("max-fn-params-bools", &mut self.max_fn_params_bools),
            ("struct-field-name-threshold", &mut self.struct_field_name_threshold),
        ] {
            if let Some(n) = int(key)? {
                *field = n;
            }
        }
        for (key, field) in [
            ("avoid-breaking-exported-api", &mut self.avoid_breaking_exported_api),
            ("accept-comment-above-attributes", &mut self.accept_comment_above_attributes),
            ("accept-comment-above-statement", &mut self.accept_comment_above_statement),
            ("lint-commented-code", &mut self.lint_commented_code),
        ] {
            if let Some(b) = flag(key)? {
                *field = b;
            }
        }
        if let Some(list) = doc.get("disallowed-methods") {
            self.disallowed_methods = DisallowedPath::list("disallowed-methods", list)?;
        }
        if let Some(b) = flag("unreadable-literal-lint-fractions")? {
            self.lint_fractions = b;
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
            self.msrv = minor_of(version);
        }
        self.flow.apply_clippy_toml(&doc)?;
        Ok(())
    }

    /// Take the edition and `rust-version` of the package that the manifest `doc` describes: its own, or those of the
    /// root's `[workspace.package]` (`workspace`, which has been through [`Config::apply_manifest`]) when it says
    /// `.workspace = true`. A package with no edition is in 2015.
    pub(crate) fn apply_package(&mut self, doc: &toml::Table, workspace: &Config) {
        let package = doc.get("package").and_then(toml::Value::as_table);
        let key = |name: &str| package.and_then(|p| p.get(name));
        let inherited = |value: Option<&toml::Value>| value.and_then(|v| v.get("workspace")).and_then(toml::Value::as_bool) == Some(true);
        self.edition =
            if inherited(key("edition")) { workspace.workspace_package.0 } else { key("edition").and_then(year_of) }.unwrap_or(2015);
        let version = if inherited(key("rust-version")) {
            workspace.workspace_package.1
        } else {
            key("rust-version").and_then(toml::Value::as_str).and_then(minor_of)
        };
        self.msrv = version;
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
        if let Some(package) = root.filter(|_| workspace).and_then(|w| w.get("package")).and_then(toml::Value::as_table) {
            let version = package.get("rust-version").and_then(toml::Value::as_str).and_then(minor_of);
            self.workspace_package = (package.get("edition").and_then(year_of), version);
        }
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
            if name == WARNINGS {
                self.warnings = level;
            }
            for &lint in Lint::ALL {
                if let Some(by_group) = names(lint, &name)
                    && self.level(lint) != Level::Forbid
                {
                    self.levels.insert(lint, Set { level, by_group });
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{Config, Level, Lint, lint_source};

    /// The levels of `needless_bool` (warn by default) and `unwrap_used` (allow) in a crate with the inner attributes
    /// `attrs`, under `config`; `allow` when the lint says nothing.
    fn levels(config: &Config, attrs: &str) -> (Level, Level) {
        let text =
            format!("{attrs}\nfn f(c: bool) -> bool {{ if c {{ true }} else {{ false }} }}\nfn g(o: Option<u8>) {{ o.unwrap(); }}\n");
        let found = lint_source(&text, config);
        let level = |lint| found.iter().find(|f| f.lint == lint).map_or(Level::Allow, |f| f.level);
        (level(Lint::NeedlessBool), level(Lint::UnwrapUsed))
    }

    // Each is clippy 1.100.1's answer (2026-12-20).
    #[test]
    fn warnings_is_the_level_of_what_is_at_warn() {
        use Level::{Allow, Deny, Warn};
        for (attrs, want) in [
            ("#![deny(warnings)]", (Deny, Allow)),
            ("#![allow(warnings)]", (Allow, Allow)),
            ("#![expect(warnings)]", (Allow, Allow)),
            ("#![deny(warnings)] #![warn(clippy::needless_bool, clippy::unwrap_used)]", (Deny, Deny)),
            ("#![warn(clippy::needless_bool)] #![deny(warnings)] #![allow(warnings)]", (Allow, Allow)),
            ("#![deny(warnings)] #![warn(warnings)]", (Warn, Allow)),
            ("#![deny(clippy::needless_bool)] #![allow(warnings)]", (Deny, Allow)),
            ("#![warn(clippy::unwrap_used)] #![deny(clippy::warnings)]", (Warn, Warn)),
            ("#![forbid(warnings)] #![allow(clippy::needless_bool)]", (Allow, Allow)),
            ("#![forbid(warnings)] #![allow(warnings)]", (Allow, Allow)),
        ] {
            assert_eq!(levels(&Config::default(), attrs), want, "{attrs}");
        }
    }

    #[test]
    fn a_forbid_of_a_group_can_be_lowered_and_one_of_the_lint_can_not() {
        assert_eq!(levels(&Config::default(), "#![forbid(clippy::all)] #![allow(clippy::needless_bool)]").0, Level::Allow);
        assert_eq!(levels(&Config::default(), "#![forbid(clippy::needless_bool)] #![deny(clippy::all)]").0, Level::Forbid);
        let mut config = Config::default();
        config
            .apply_manifest("[lints.clippy]\nall = { level = \"forbid\", priority = -1 }\nneedless_bool = \"allow\"\n", false)
            .expect("valid");
        assert_eq!(levels(&config, "").0, Level::Forbid);
        assert_eq!(levels(&config, "#![allow(clippy::needless_bool)]").0, Level::Allow);
    }

    #[test]
    fn the_last_forbid_says_whether_a_group_s_can_be_lowered() {
        // Each is clippy 1.100.1's answer (2026-12-20).
        let last = "#![forbid(clippy::needless_bool)] #![forbid(clippy::all)] #![allow(clippy::complexity)]";
        assert_eq!(levels(&Config::default(), last).0, Level::Allow);
        let first = "#![forbid(clippy::all)] #![forbid(clippy::needless_bool)] #![deny(clippy::complexity)]";
        assert_eq!(levels(&Config::default(), first).0, Level::Forbid);
    }

    /// What an attribute says besides lints names none: clippy 1.100.1 (2026-12-20).
    #[test]
    fn a_reason_and_a_comment_are_no_lints() {
        for attrs in [
            "#![allow(dead_code, reason = \"silences errors, warnings, and notes\")]",
            "#![deny(dead_code, reason = \"a) , clippy::needless_bool, (b\")]",
            "#![allow(dead_code, reason = r#\"a, \" warnings, b\"#)]",
            "#![allow(dead_code /*, warnings, */)]",
            "#![allow(dead_code // , clippy::style,\n)]",
            "#![cfg_attr(not(docsrs), allow(dead_code, reason = \"a, warnings, b\"))]",
        ] {
            assert_eq!(levels(&Config::default(), attrs).0, Level::Warn, "{attrs}");
        }
        for attrs in ["#![allow(clippy :: needless_bool /* x */, reason = \"a) b, ((\")]", "#![allow(clippy::needless_bool,)]"] {
            assert_eq!(levels(&Config::default(), attrs).0, Level::Allow, "{attrs}");
        }
    }

    /// Clippy 1.100.1's answers for a library, whose builds are one without `cfg(test)` and one with it (2026-12-20).
    #[test]
    fn a_cfg_attr_sets_a_level_in_the_builds_that_have_it() {
        use Level::{Deny, Warn};
        let all = |attrs: &str| {
            let text = format!("{attrs}\nfn f(c: bool) -> bool {{ if c {{ true }} else {{ false }} }}\n");
            lint_source(&text, &Config::default()).iter().map(|f| f.level).collect::<Vec<_>>()
        };
        for (attrs, want) in [
            ("#![cfg_attr(not(test), deny(warnings))]", &[Warn, Deny][..]),
            ("#![cfg_attr(test, deny(warnings))]", &[Warn, Deny]),
            ("#![cfg_attr(not(test), allow(warnings))]", &[Warn]),
            ("#![cfg_attr(test, allow(warnings))]", &[Warn]),
            ("#![cfg_attr(not(docsrs), allow(warnings), deny(clippy::needless_bool))]", &[Deny]),
            ("#![cfg_attr(docsrs, allow(warnings))]", &[Warn]),
            // A feature may be on or off: the level without it is taken.
            ("#![cfg_attr(feature = \"a\", allow(warnings))]", &[Warn]),
            ("#![cfg_attr(not(docsrs), cfg_attr(not(miri), deny(warnings)))]", &[Deny]),
        ] {
            assert_eq!(all(attrs), want, "{attrs}");
        }
        let within = |cfg: &str| all(&format!("#![cfg_attr(not(test), deny(warnings))]\n#[cfg({cfg})]"));
        assert_eq!(within("all(test, not(miri))"), [Warn]);
        assert_eq!(within("not(test)"), [Deny]);
        assert_eq!(within("any(test, feature = \"a\")"), [Warn]);
        assert_eq!(within("feature = \"a\""), [Warn, Deny]);
    }

    #[test]
    fn warnings_in_a_manifest_and_on_the_command_line() {
        let with = |level: &str, deny_warnings: bool| {
            let mut config = Config { deny_warnings, ..Config::default() };
            let text =
                format!("[lints.rust]\nwarnings = \"{level}\"\n[lints.clippy]\nunwrap_used = {{ level = \"warn\", priority = 9 }}\n");
            config.apply_manifest(&text, false).expect("valid");
            config
        };
        for (level, deny_warnings, attrs, want) in [
            ("deny", false, "", Level::Deny),
            ("allow", false, "", Level::Allow),
            ("allow", true, "", Level::Deny),
            ("warn", true, "", Level::Deny),
            ("warn", true, "#![allow(warnings)]", Level::Allow),
            ("warn", true, "#![warn(warnings)]", Level::Warn),
            ("forbid", false, "", Level::Forbid),
            ("forbid", true, "", Level::Forbid),
            ("forbid", false, "#![allow(warnings)]", Level::Allow),
        ] {
            assert_eq!(levels(&with(level, deny_warnings), attrs), (want, want), "{level} {deny_warnings} {attrs}");
        }
        let mut config = with("warn", true);
        config.force_warn.push(Lint::UnwrapUsed);
        assert_eq!(levels(&config, ""), (Level::Deny, Level::Warn));
    }
}
