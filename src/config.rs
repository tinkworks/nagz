//! Lint levels, read from the `[workspace.lints]` and `[lints]` tables of a `Cargo.toml`.

use crate::builds::Features;
use crate::builds::NEVER;
use crate::check_cfg::CheckCfg;
pub use crate::levels::Level;
pub(crate) use crate::levels::Set;
use crate::levels::{after_attribute, after_flag, reported, warnings_level};
use crate::preview::{self, LintSet};
use crate::targets::Builds;
use crate::{Lint, Rustflags, cfg, manifest};
use std::borrow::Cow;
use std::cell::LazyCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

impl Level {
    pub(crate) fn parse(word: &str) -> Option<Level> {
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

/// An entry of clippy.toml's `disallowed-methods` and the other lists of paths: a path, and what clippy says about it.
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
    pub(crate) fn list(key: &str, value: &toml::Value) -> Result<Vec<DisallowedPath>, String> {
        let bad = || format!("`{key}` is a list of paths, or of tables with a `path`");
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

/// An entry of clippy.toml's `enforced-import-renames`: a path, and the name that a `use` of it must give it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportRename {
    /// The fully qualified path, as written.
    pub path: String,
    pub rename: String,
}

impl ImportRename {
    /// The entries of a list of tables (`{ path, rename }`).
    pub(crate) fn list(value: &toml::Value) -> Result<Vec<ImportRename>, String> {
        let entry = |entry: &toml::Value| {
            let text = |name: &str| entry.get(name).and_then(toml::Value::as_str).map(str::to_string);
            Some(ImportRename { path: text("path")?, rename: text("rename")? })
        };
        let list = value.as_array().and_then(|all| all.iter().map(entry).collect());
        list.ok_or_else(|| "`enforced-import-renames` is a list of tables with a `path` and a `rename`".to_string())
    }
}

/// The `clippy.toml` that is the first file clippy has loaded, before the root of the crate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Loaded {
    /// There is none: the root is the first.
    Nothing,
    /// One with no text, which has no first line.
    Empty,
    Lines,
}

impl Loaded {
    /// What the `clippy.toml` with the text `text` is. rustc takes a byte order mark away.
    pub(crate) fn of(text: &str) -> Loaded {
        if text.strip_prefix('\u{feff}').unwrap_or(text).is_empty() { Loaded::Empty } else { Loaded::Lines }
    }
}

/// Which lints run, at what level, and the `clippy.toml` options the ported lints read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    levels: BTreeMap<Lint, Set>,
    /// The level of `warnings` that the manifest and the command line set, but for a last `-D warnings`: that is
    /// [`Config::deny_warnings`].
    warnings: Level,
    /// The last of them says `allow`, after a `forbid` too: rustc then prints no warning, whatever an attribute says.
    no_warnings: bool,
    /// `too-many-arguments-threshold` in clippy.toml.
    pub too_many_arguments_threshold: usize,
    /// `type-complexity-threshold` in clippy.toml.
    pub type_complexity_threshold: u64,
    /// `allow-unwrap-in-tests` in clippy.toml: `unwrap_used` is silent in test code.
    pub allow_unwrap_in_tests: bool,
    /// `allow-unwrap-in-consts` in clippy.toml: `unwrap_used` is silent where a constant is computed. On by default.
    pub allow_unwrap_in_consts: bool,
    /// `allow-expect-in-tests` in clippy.toml: `expect_used` is silent in test code.
    pub allow_expect_in_tests: bool,
    /// `allow-expect-in-consts` in clippy.toml: `expect_used` is silent where a constant is computed. On by default.
    pub allow_expect_in_consts: bool,
    /// `allow-panic-in-tests` in clippy.toml: `panic` is silent in test code.
    pub allow_panic_in_tests: bool,
    /// `allow-comparison-to-zero` in clippy.toml: `modulo_arithmetic` leaves `a % 2 == 0`.
    pub allow_comparison_to_zero: bool,
    /// `allow-indexing-slicing-in-tests` in clippy.toml: `indexing_slicing` is silent in test code.
    pub allow_indexing_slicing_in_tests: bool,
    /// `suppress-restriction-lint-in-const` in clippy.toml: `indexing_slicing` and `out_of_bounds_indexing` are silent in constants and `const fn`s.
    pub suppress_restriction_lint_in_const: bool,
    /// `allow-dbg-in-tests` in clippy.toml: `dbg_macro` is silent in test code.
    pub allow_dbg_in_tests: bool,
    /// `allow-print-in-tests` in clippy.toml: the print lints (`print_stdout`, `print_stderr`, `print_literal`, `print_with_newline`
    /// and `println_empty_string`) are silent in test code.
    pub allow_print_in_tests: bool,
    /// The crate root has `#![no_std]`.
    pub no_std: bool,
    /// Or one of the package's roots names it, maybe under a `cfg_attr`.
    pub(crate) names_no_std: bool,
    /// The package's edition: 2015 when its `Cargo.toml` has none, and 2024 for a file without one.
    pub edition: u16,
    /// The edition of a root manifest's `[workspace.package]`, which a member takes with `.workspace = true`.
    workspace_package: Option<u16>,
    /// `unreadable-literal-lint-fractions` in clippy.toml: a long fraction without groups is `unreadable_literal`'s, and
    /// not compared with the groups before the point.
    pub lint_fractions: bool,
    /// `literal-representation-threshold` in clippy.toml: the least number that is `decimal_literal_representation`'s.
    pub literal_representation_threshold: u64,
    /// `semicolon-inside-block-ignore-singleline` in clippy.toml: `semicolon_inside_block` leaves a block alone whose value ends on its last line.
    pub semicolon_inside_block_ignore_singleline: bool,
    /// `semicolon-outside-block-ignore-multiline` in clippy.toml: `semicolon_outside_block` leaves a block alone whose last `;` isn't on its last line.
    pub semicolon_outside_block_ignore_multiline: bool,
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
    /// `max-trait-bounds` in clippy.toml.
    pub max_trait_bounds: u64,
    /// `struct-field-name-threshold` in clippy.toml.
    pub struct_field_name_threshold: u64,
    /// Which `clippy.toml` clippy loads before the crate: it looks for some comments in the first file that it has loaded.
    pub(crate) loaded: Loaded,
    /// `accept-comment-above-attributes` in clippy.toml: `undocumented_unsafe_blocks` takes a comment above the attributes.
    pub accept_comment_above_attributes: bool,
    /// `accept-comment-above-statement` in clippy.toml: `undocumented_unsafe_blocks` takes a comment above the statement.
    pub accept_comment_above_statement: bool,
    /// `await-holding-invalid-types` in clippy.toml.
    pub await_holding_invalid_types: Vec<DisallowedPath>,
    /// `disallowed-fields` in clippy.toml.
    pub disallowed_fields: Vec<DisallowedPath>,
    /// `disallowed-macros` in clippy.toml.
    pub disallowed_macros: Vec<DisallowedPath>,
    /// `disallowed-methods` in clippy.toml.
    pub disallowed_methods: Vec<DisallowedPath>,
    /// `disallowed-types` in clippy.toml.
    pub disallowed_types: Vec<DisallowedPath>,
    /// The paths by which the libraries of the tree that the package names hand on what `disallowed-methods` names of std's.
    pub(crate) reexports: crate::reexports::Reexports,
    /// `enforced-import-renames` in clippy.toml.
    pub enforced_import_renames: Vec<ImportRename>,
    /// `allow-one-hash-in-raw-strings` in clippy.toml: `r#""#` is no more hashes than `needless_raw_string_hashes` needs.
    pub allow_one_hash_in_raw_strings: bool,
    /// What `-W`, `-A`, `-D` and `-F` name on the command line, in order: they come after the manifest's levels.
    command_line: Vec<(String, Level)>,
    /// `restriction` has a level above allow in a manifest's `[lints.clippy]`, which cargo hands to clippy on the command
    /// line.
    pub restriction_on_command_line: bool,
    /// The crate root's level attributes (`warn(..)`, `cfg_attr(test,allow(..))`), in order, for every file of the
    /// crate.
    crate_levels: Vec<String>,
    /// The features of the package that are on.
    pub(crate) features: Features,
    /// The target that clippy builds for, when the caller names one: `CARGO_BUILD_TARGET`. It goes before what cargo's
    /// configuration says; without either it is this machine's.
    pub build_target: Option<String>,
    /// The options of the doc lints, of `wildcard_imports`, of the name lints and of `pub_underscore_fields`.
    pub(crate) docs: crate::syntax::doc_markdown::Options,
    pub(crate) imports: crate::syntax::imports::Options,
    pub(crate) names: crate::syntax::non_expressive_names::Options,
    pub(crate) item_lints: crate::syntax::item_lints::Options,
    /// The options of the number lints.
    pub(crate) numbers: crate::syntax::numbers::Options,
    /// Lints that warn wherever they fire, whatever a manifest or an attribute says: rustc's `--force-warn`.
    pub force_warn: Vec<Lint>,
    /// The levels in the environment's `RUSTFLAGS`, which a run on a tree puts before those of the command line. A text by itself
    /// ([`lint_source`](crate::lint_source)) has none of them, and neither has a file's own configuration, which has their levels.
    pub rustflags: Rustflags,
    /// `--cap-lints` in `RUSTFLAGS`: no lint is reported above it but by [`Config::force_warn`].
    pub(crate) cap: Option<Level>,
    /// This for the crates that cargo gives no `RUSTFLAGS` to, a package's build script and proc macro, where that differs.
    pub(crate) host: Option<Box<Config>>,
    /// Report what is in code that clippy's build here is known to leave out: `--check-cfg-off`, for a run on a tree. A text by itself
    /// is checked whole in any case.
    pub check_cfg_off: bool,
    /// Whether that is left to clippy: neither the caller nor the codebase asked for it.
    pub(crate) only_built: bool,
    /// For the lints on one file or module: whether the build here without `cfg(test)`, and the one with it, surely lacks it by what is above it,
    /// where it is checked all the same. What this run says of a `cfg_attr` counts for nothing in such code.
    pub(crate) off_above: [bool; 2],
    /// Which names a `cfg` may have in the package, for `unexpected_cfgs`. Without it, as for a text by itself, that says nothing.
    pub(crate) check_cfg: Option<Arc<CheckCfg>>,
    /// What is at warn is at deny, unless an attribute sets `warnings` nearer: `cargo clippy -- -D warnings`. A later `warnings`
    /// of [`Config::set_on_command_line`] sets it anew.
    pub deny_warnings: bool,
    /// The directory in which the search for a `clippy.toml` starts for every package, whichever has one nearer: what
    /// `CLIPPY_CONF_DIR` names, as [`conf_dir`](crate::conf_dir) gives it.
    pub conf_dir: Option<PathBuf>,
    /// The names in a `cfg` that the environment may set, for a run on a tree: see [`Config::read_environment`].
    pub(crate) environment: Features,
    /// Cargo's own directory, where it keeps the sources of what the tree depends on: see [`Config::read_environment`].
    pub(crate) cargo_home: Option<PathBuf>,
    /// The files and directories, by their paths from the root, whose files aren't linted unless a crate of the workspace is
    /// seen to load them: see [`crate::Skip`]. Only a run's own configuration has any, and no file's: they change no answer.
    /// `skip` in nagz's table of the root's manifest names more.
    pub skip: Vec<PathBuf>,
    /// The options of the lints that read names.
    pub(crate) items: crate::item_options::ItemOptions,
    /// The edition, the MSRV and the options of the lints of control flow and matches (`src/syntax/flow/`).
    pub(crate) flow: crate::syntax::flow::Flow,
    /// The lints that are checked: every one here, and in a run on a tree those that [`crate::preview`] says. A lint that isn't
    /// among them is at allow everywhere, whatever names it.
    pub(crate) on: LintSet,
    /// The lints that are turned on and that this run can't answer, since it has no types: [`Lint::needs_types`].
    pub(crate) untyped: LintSet,
    /// The run is one with `--types`.
    pub(crate) types: bool,
    /// What `--preview` names.
    pub(crate) by_caller: BTreeSet<Lint>,
    /// The levels that a manifest gives to those of [`Aside`].
    asides: BTreeMap<Aside, Set>,
}

/// A lint of clippy's that nagz doesn't port, or not for this, and that another waits for: clippy has a finding of the other only
/// where this one is allowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Aside {
    MatchAsRef,
    OptionMapUnitFn,
    RefPatterns,
}

impl Aside {
    const ALL: [Aside; 3] = [Aside::MatchAsRef, Aside::OptionMapUnitFn, Aside::RefPatterns];

    /// Its level where nothing sets one, by its group.
    fn default_level(self) -> Set {
        let level = if self == Aside::RefPatterns { Level::Allow } else { Level::Warn };
        Set { level, by_group: false }
    }

    /// The one that `lint` waits for wherever it is.
    pub(crate) fn before(lint: Lint) -> Option<Aside> {
        (lint == Lint::ToplevelRefArg).then_some(Aside::RefPatterns)
    }

    /// [`names`] for this.
    fn named(self, name: &str) -> Option<bool> {
        let (own, groups): (_, &[_]) = match self {
            Aside::MatchAsRef => ("clippy::match_as_ref", &["clippy::all", "clippy::complexity"]),
            Aside::OptionMapUnitFn => ("clippy::option_map_unit_fn", &["clippy::all", "clippy::complexity"]),
            Aside::RefPatterns => ("clippy::ref_patterns", &["clippy::restriction"]),
        };
        if name == own { Some(false) } else { groups.contains(&name).then_some(true) }
    }
}

impl Default for Config {
    /// Clippy's defaults for the ported lints: the ones in its default groups warn, the
    /// restriction lints are off, and rustc's lint against unsafe code is off.
    fn default() -> Config {
        let levels = Lint::ALL.iter().map(|&l| (l, Set { level: l.default_level(), by_group: false })).collect();
        Config {
            levels,
            warnings: Level::Warn,
            no_warnings: false,
            too_many_arguments_threshold: 7,
            type_complexity_threshold: 250,
            allow_unwrap_in_tests: false,
            allow_unwrap_in_consts: true,
            allow_expect_in_tests: false,
            allow_expect_in_consts: true,
            allow_panic_in_tests: false,
            allow_comparison_to_zero: true,
            allow_indexing_slicing_in_tests: false,
            suppress_restriction_lint_in_const: false,
            allow_dbg_in_tests: false,
            allow_print_in_tests: false,
            no_std: false,
            names_no_std: false,
            edition: 2024,
            workspace_package: None,
            lint_fractions: true,
            literal_representation_threshold: 16384,
            semicolon_inside_block_ignore_singleline: false,
            semicolon_outside_block_ignore_multiline: false,
            check_private_items: false,
            macro_braces: Vec::new(),
            elides_no_static: false,
            cognitive_complexity_threshold: 25,
            too_many_lines_threshold: 100,
            max_struct_bools: 3,
            max_fn_params_bools: 3,
            max_trait_bounds: 3,
            struct_field_name_threshold: 3,
            loaded: Loaded::Nothing,
            accept_comment_above_attributes: true,
            accept_comment_above_statement: true,
            await_holding_invalid_types: Vec::new(),
            disallowed_fields: Vec::new(),
            disallowed_macros: Vec::new(),
            disallowed_methods: Vec::new(),
            disallowed_types: Vec::new(),
            reexports: crate::reexports::Reexports::default(),
            enforced_import_renames: Vec::new(),
            allow_one_hash_in_raw_strings: false,
            command_line: Vec::new(),
            restriction_on_command_line: false,
            crate_levels: Vec::new(),
            features: Features::new(),
            build_target: None,
            docs: crate::syntax::doc_markdown::Options::default(),
            imports: crate::syntax::imports::Options::default(),
            names: crate::syntax::non_expressive_names::Options::default(),
            item_lints: crate::syntax::item_lints::Options::default(),
            numbers: crate::syntax::numbers::Options::default(),
            force_warn: Vec::new(),
            rustflags: Rustflags::default(),
            cap: None,
            host: None,
            check_cfg_off: false,
            only_built: false,
            off_above: [false; 2],
            check_cfg: None,
            deny_warnings: false,
            conf_dir: None,
            cargo_home: None,
            environment: Features::new(),
            skip: Vec::new(),
            items: crate::item_options::ItemOptions::default(),
            flow: crate::syntax::flow::Flow::default(),
            on: LintSet::EVERY,
            untyped: LintSet::of(&[]),
            types: false,
            asides: BTreeMap::new(),
            by_caller: BTreeSet::new(),
        }
    }
}

/// A Rust version: major, minor and patch.
pub(crate) use crate::syntax::flow::options::Version;

/// `1.70`, `1.70.0` or `1.70.0-nightly` as a version: the one reading of a Rust version, that of the lints of control
/// flow too.
pub(crate) use crate::syntax::flow::options::version as parse_version;

/// What clippy would refuse in the keys of the lints of batch 12: a list that isn't of names, a way of behaving that it hasn't.
pub(crate) fn check_options(doc: &toml::Table) -> Result<(), String> {
    let strip = |e: String| e.trim_start_matches("clippy.toml: ").to_string();
    crate::syntax::doc_markdown::Options::default().apply(doc).map_err(strip)?;
    crate::syntax::imports::Options::default().apply(doc).map_err(strip)?;
    crate::syntax::non_expressive_names::Options::default().apply(doc).map_err(strip)?;
    crate::syntax::item_lints::Options::default().apply(doc).map_err(strip)?;
    crate::syntax::numbers::Options::default().apply(doc).map_err(strip)?;
    crate::order_options::OrderOptions::default().apply(doc)
}

/// Whether the Rust `version` ("1.16" or "1.16.0") is before 1.`minor`.
pub(crate) fn is_before(version: &str, minor: u32) -> bool {
    let mut parts = version.split('.').map(str::parse::<u32>);
    parts.next() == Some(Ok(1)) && parts.next().is_some_and(|m| m.is_ok_and(|m| m < minor))
}

impl Config {
    /// Whether the Rust version that the crate says it needs is before 1.`minor`.
    #[must_use]
    pub fn msrv_before(&self, minor: u32) -> bool {
        self.msrv().is_some_and(|m| m < (1, u64::from(minor), 0))
    }
}

/// The edition that `Cargo.toml`'s `edition` is, as a year.
fn year_of(edition: &toml::Value) -> Option<u16> {
    edition.as_str()?.parse().ok()
}

/// May `text` name `lint`, by itself, by an old name or by one of its groups? It may say yes for nothing.
pub(crate) fn may_name(lint: Lint, text: &str) -> bool {
    let bare = lint.name().trim_start_matches("clippy::");
    text.contains(bare)
        || crate::old_names::old_names(lint.name()).any(|old| text.contains(old))
        || lint.groups().iter().any(|g| text.contains(g.trim_start_matches("clippy::")))
}

/// Whether `name` names `lint`: by itself (false) or by one of its groups (true). A lint's old name is its own.
fn names(lint: Lint, name: &str) -> Option<bool> {
    let name = crate::old_names::current(name);
    if name == lint.name() { Some(false) } else { lint.groups().contains(&name).then_some(true) }
}

impl Rustflags {
    /// Whether a `--force-warn` names `lint` or a group of its.
    pub(crate) fn forces(&self, lint: Lint) -> bool {
        self.force_warn.iter().any(|name| names(lint, name).is_some())
    }

    /// Whether each `--force-warn` for `lint` names a group, and there is one.
    pub(crate) fn forces_by_group(&self, lint: Lint) -> bool {
        self.forces(lint) && !self.force_warn.iter().any(|name| names(lint, name) == Some(false))
    }
}

/// Whether the attribute `text`, as [`crate::modtree::attr_text`] gives it, sets the level of a ported lint in some build, or that of
/// one that a ported lint waits for.
pub(crate) fn sets_a_level(text: &str) -> bool {
    let waited_for = |name: &str| Aside::ALL.iter().any(|aside| aside.named(name).is_some());
    let known = |name: &str| (name == WARNINGS || waited_for(name) || Lint::ALL.iter().any(|&l| names(l, name).is_some())).then_some(false);
    crate::source::text_level(text, &|when| [false, true].iter().any(|&test| cfg::holds(when, test) != Some(false)), &known).is_some()
}

impl Config {
    /// The level of `lint` by its name and its groups. What `warnings` makes of one at warn isn't in it.
    #[must_use]
    pub fn level(&self, lint: Lint) -> Level {
        self.levels.get(&lint).map_or(Level::Allow, |s| s.level)
    }

    /// May `lint`, which is off by default, be reported under this and under `attrs`, the attributes above a file as
    /// [`crate::modtree::attr_text`] gives them? It may say yes for nothing.
    pub(crate) fn may_report<'a>(&'a self, lint: Lint, attrs: impl Iterator<Item = &'a String>) -> bool {
        self.on.has(lint)
            && (self.level(lint) > Level::Allow
                || self.force_warn.contains(&lint)
                || self.command_line.iter().any(|(name, level)| *level > Level::Allow && names(lint, name).is_some())
                || self.crate_levels.iter().chain(attrs).any(|text| may_name(lint, text)))
    }

    /// These with only the lints on that are in `lints` too.
    pub(crate) fn only(&self, lints: &LintSet) -> Config {
        let mut out = self.clone();
        out.on = self.on.split(lints).0;
        out
    }

    /// Check the lint `name` in a run on a tree though it is in preview, or every one with `all`: `--preview`. Its level is
    /// what it would be for clippy. A text by itself ([`lint_source`](crate::lint_source)) is of no codebase, and is
    /// checked with every lint in any case.
    ///
    /// # Errors
    /// nagz ports no lint of that name.
    pub fn preview(&mut self, name: &str) -> Result<(), String> {
        self.by_caller.extend(preview::asked(name)?);
        Ok(())
    }

    /// The default with every lint in preview checked: for a comparison with clippy, and for tests.
    #[must_use]
    pub fn with_every_preview() -> Config {
        Config { by_caller: Lint::ALL.iter().copied().collect(), ..Config::default() }
    }

    /// Take what the variables `vars` of the environment say of the names in a `cfg`, by `RUSTFLAGS` and the like, and what the
    /// configuration in cargo's own directory `home` does: code under such a name isn't known to be off. Without this call nagz takes
    /// neither to set any, and leaves out findings in code that clippy builds only with them.
    ///
    /// `home` also has the sources of the packages outside of the tree, which `disallowed_methods` reads for what they hand on of std's.
    pub fn read_environment(&mut self, vars: impl Iterator<Item = (String, String)>, home: Option<&std::path::Path>) {
        self.environment = crate::setters::by_environment(vars, home);
        self.cargo_home = home.map(PathBuf::from);
    }

    /// What `-W` and the like name on the command line.
    pub(crate) fn command_line_names(&self) -> impl Iterator<Item = &str> {
        self.command_line.iter().map(|(name, _)| name.as_str())
    }

    /// The level of a lint that nagz doesn't port and a manifest has at `level`: `warnings` counts for it too.
    pub(crate) fn with_warnings(&self, level: Level) -> Level {
        self.capped(reported(level, warnings_level(self.warnings, self.deny_warnings)))
    }

    /// `level` under `--cap-lints`, which is the last to count: for an attribute and `warnings` too.
    fn capped(&self, level: Level) -> Level {
        self.cap.map_or(level, |cap| level.min(cap))
    }

    /// Whether what `lint` finds at `level` isn't printed: at warn, after a last `-A warnings` or a manifest's, which a
    /// `#![warn(warnings)]` doesn't take back. The lint isn't allowed there for that: clippy still looks, and what it finds
    /// counts for other findings.
    pub(crate) fn is_silent(&self, lint: Lint, level: Level) -> bool {
        level == Level::Warn && self.no_warnings && !self.deny_warnings && !self.force_warn.contains(&lint)
    }

    /// The crate root's level attributes, in order.
    pub(crate) fn crate_levels(&self) -> &[String] {
        &self.crate_levels
    }

    /// Whether `name` is `warnings`, a ported lint, or a group that a ported lint is in: what `-W` and the like can take.
    /// A group of clippy's with no ported lint in it is refused as a lint is: it would check nothing more.
    #[must_use]
    pub fn knows(name: &str) -> bool {
        name == WARNINGS || Lint::ALL.iter().any(|&l| names(l, name).is_some())
    }

    /// Set the level of the lint or group `name` as `-W name`, `-A`, `-D` or `-F` does on the command line, after the
    /// manifest's levels and before attributes. A name that no ported lint has is ignored, as in a manifest; the command
    /// line refuses one first, with [`Config::knows`].
    pub fn set_on_command_line(&mut self, name: &str, level: Level) {
        if name == WARNINGS {
            self.no_warnings = level == Level::Allow;
            self.deny_warnings = level == Level::Deny;
            if !self.deny_warnings && self.warnings != Level::Forbid {
                self.warnings = level;
            }
        }
        // clippy looks at each `-W` of the group as it is given: a later `-A` of it doesn't take that back.
        if name == "clippy::restriction" && level > Level::Allow {
            self.restriction_on_command_line = true;
        }
        self.command_line.push((name.to_string(), level));
    }

    /// Take the command line's levels from `other`, which has them.
    pub(crate) fn command_line_from(&mut self, other: &Config) {
        self.command_line.clone_from(&other.command_line);
        self.force_warn.clone_from(&other.force_warn);
        self.cap = other.cap;
        // A caller may have set it without a flag.
        self.deny_warnings = other.deny_warnings;
        self.command_line_again();
    }

    /// Set the levels of the command line once more, after a manifest's.
    pub(crate) fn command_line_again(&mut self) {
        let deny_warnings = self.deny_warnings;
        for (name, level) in std::mem::take(&mut self.command_line) {
            self.set_on_command_line(&name, level);
        }
        self.deny_warnings = deny_warnings;
    }

    /// This without what `RUSTFLAGS` gave.
    pub(crate) fn without_rustflags(&self) -> Config {
        Config { rustflags: Rustflags::default(), ..self.clone() }
    }

    /// This without what it is for a build script.
    pub(crate) fn without_host(&self) -> Config {
        Config { host: None, ..self.clone() }
    }

    /// This with the levels of its [`Config::rustflags`], which come before those of the command line.
    pub(crate) fn with_rustflags(&self) -> Config {
        let mut out = self.without_rustflags();
        let flags = &self.rustflags;
        if flags.is_empty() {
            return out;
        }
        let own = std::mem::take(&mut out.command_line);
        for (name, level) in flags.levels.iter().chain(&own) {
            out.set_on_command_line(name, *level);
        }
        // A caller may have set it without a flag.
        out.deny_warnings |= self.deny_warnings;
        out.cap = flags.cap;
        // clippy-driver runs no lint of clippy's under `--cap-lints allow`, unless a `--force-warn` beside it names one: it doesn't
        // look for one among the arguments after `--`.
        if flags.cap == Some(Level::Allow) && !flags.force_warn.iter().any(|name| name.starts_with("clippy::")) {
            out.force_warn.retain(|lint| !lint.name().starts_with("clippy::"));
        }
        out.force_warn.extend(Lint::ALL.iter().filter(|&&lint| flags.forces(lint)));
        out.restriction_on_command_line |= flags.force_warn.iter().any(|name| name == "clippy::restriction");
        out
    }

    /// The configuration of a crate of the package that has this one: `host` says that it is a build script or a proc macro.
    pub(crate) fn for_crate(&self, host: bool) -> &Config {
        self.host.as_deref().filter(|_| host).unwrap_or(self)
    }

    /// Change this, and what it is for a build script where that differs.
    pub(crate) fn change_both(&mut self, change: impl Fn(&mut Config)) {
        if let Some(host) = &mut self.host {
            change(host);
        }
        change(self);
    }

    /// This with the levels of `other`.
    pub(crate) fn with_levels_of(&self, other: &Config) -> Config {
        Config {
            levels: other.levels.clone(),
            asides: other.asides.clone(),
            warnings: other.warnings,
            no_warnings: other.no_warnings,
            deny_warnings: other.deny_warnings,
            command_line: other.command_line.clone(),
            restriction_on_command_line: other.restriction_on_command_line,
            force_warn: other.force_warn.clone(),
            cap: other.cap,
            host: None,
            ..self.clone()
        }
    }

    /// The Rust version the crate must build with: `msrv` in clippy.toml, else `rust-version` in Cargo.toml (its own or
    /// the workspace's), as the lints of control flow read it.
    pub(crate) fn msrv(&self) -> Option<Version> {
        self.flow.msrv
    }

    /// Set the level of `lint`.
    pub fn set(&mut self, lint: Lint, level: Level) {
        self.levels.insert(lint, Set { level, by_group: false });
    }

    /// Take the crate root's level attributes (`#![allow(..)]`, `#![warn(..)]`, `#![cfg_attr(test, allow(..))]`) as
    /// applying to every file of the crate: a file doesn't see the root's attributes by itself.
    pub fn allow_from_crate_root(&mut self, root_source: &str) {
        let (levels, no_std) = crate::source::crate_attrs(root_source);
        self.crate_levels.extend(levels);
        self.no_std |= no_std;
        self.names_no_std |= root_source.contains("no_std");
    }

    /// This without the levels [`Config::allow_from_crate_root`] added: what a walk from a crate's root, which reads
    /// that root's attributes itself, starts from.
    pub(crate) fn without_crate_root(&self) -> Config {
        let host = self.host.as_ref().map(|host| Box::new(host.without_crate_root()));
        Config { crate_levels: Vec::new(), host, ..self.clone() }
    }

    /// This with what the attributes of a crate's `root` say of `lint`, for each of the `builds` (whether they have `cfg(test)`) in
    /// which that is known. A build that the root's own `cfg` leaves out has none of its attributes, for clippy too. One where a
    /// predicate that isn't known may allow the lint is left out, as is one where such a `cfg` decides.
    pub(crate) fn of_crate(&self, lint: Lint, root: &str, builds: &[bool]) -> Vec<(Config, bool)> {
        let bare = self.without_crate_root();
        let mut own = bare.clone();
        own.allow_from_crate_root(root);
        let attrs = crate::source::file_attrs(root);
        let in_build = |test: bool| {
            let known =
                |when: &str| cfg::holds(when, test).or_else(|| cfg::holds_here(when, test, &self.features, self.build_target.as_deref()));
            let kept: Vec<_> = attrs.iter().map(|a| crate::source::keeps(a, &known)).collect();
            if kept.contains(&Some(false)) {
                return Some((bare.clone(), test));
            }
            let allowed = |config: &Config| config.level_if_on(lint, test, &[], std::iter::empty()) == Level::Allow;
            let may_allow = |text: &String| {
                let set = |holds: &dyn Fn(&str) -> bool| {
                    crate::source::text_level(text, holds, &|name| if name == WARNINGS { Some(true) } else { names(lint, name) })
                };
                set(&|when| known(when) != Some(false)).is_some_and(|s| s.level == Level::Allow)
                    && set(&|when| known(when) == Some(true)).is_none()
            };
            let unsure = kept.contains(&None) && allowed(&own) != allowed(&bare) || own.crate_levels.iter().any(may_allow);
            (!unsure || self.force_warn.contains(&lint)).then(|| (own.clone(), test))
        };
        builds.iter().filter_map(|&test| in_build(test)).collect()
    }

    /// Whether clippy's build here, with `cfg(test)` or without it, as `test` says, is known to lack what is under all of `attrs`,
    /// as [`crate::modtree::attr_text`] gives them, and such code isn't checked. Where a predicate isn't known, it is.
    pub(crate) fn leaves_out<'a>(&self, test: bool, mut attrs: impl Iterator<Item = &'a str>) -> bool {
        let known = |when: &str| self.surely_here(when, test);
        // Of a package that is in no run here, nobody knows which targets a run has, nor of one that something else may ask for a feature.
        let unsure = || self.features.contains(&cfg::unsure_of("*")) || self.features.contains(&cfg::asked_for("*"));
        let of_a_target = |text: &str| crate::source::predicate(text) == Some(NEVER) && unsure();
        self.only_built && attrs.any(|text| crate::source::keeps(text, &known) == Some(false) && !of_a_target(text))
    }

    /// Whether the predicate `when` holds in the build with `cfg(test)` or not that a run here makes, where that is known.
    pub(crate) fn surely_here(&self, when: &str, test: bool) -> Option<bool> {
        cfg::surely_here(when, test, &self.features, self.build_target.as_deref())
    }

    /// Whether a `cfg_attr` with the predicate `when` gives what it holds in that build: by what every run of clippy settles, or else by
    /// what this one does, unless it has no such code ([`Config::off_above`]).
    pub(crate) fn gives_here(&self, when: &str, test: bool) -> Option<bool> {
        let here = || if self.off_above[usize::from(test)] { None } else { self.surely_here(when, test) };
        cfg::holds_in(when, test, &self.features).or_else(here)
    }

    /// This for code that `views` have, each with the attributes above it: with [`Config::off_above`] where none of them is in the build.
    pub(crate) fn under<'a, V: Iterator<Item = &'a String>>(&self, views: impl Iterator<Item = V> + Clone) -> Cow<'_, Config> {
        if self.only_built || views.clone().next().is_none() {
            return Cow::Borrowed(self);
        }
        let off_above = [false, true].map(|test| {
            let known = |when: &str| self.surely_here(when, test);
            views.clone().all(|mut attrs| attrs.any(|text| crate::source::keeps(text, &known) == Some(false)))
        });
        if off_above == [false; 2] { Cow::Borrowed(self) } else { Cow::Owned(Config { off_above, ..self.clone() }) }
    }

    /// [`Config::surely_here`] for code that is only looked at where it is known to be there: a feature that is on is one, whatever
    /// else may ask for it.
    pub(crate) fn built_here(&self, when: &str, test: bool) -> Option<bool> {
        cfg::built_here(when, test, &self.features, self.build_target.as_deref())
    }

    /// Whether a build here, with `cfg(test)` or without it, is known to have what is under all of `predicates`.
    pub(crate) fn surely_built<'a>(&self, predicates: impl Iterator<Item = &'a String> + Clone) -> bool {
        [false, true].iter().any(|&test| predicates.clone().all(|p| self.built_here(p, test) == Some(true)))
    }

    /// Whether the attribute `attr`, as [`crate::modtree::attr_text`] gives it, leaves what it is on in the build here with `cfg(test)` or without
    /// it, by [`Config::built_here`]: only a `cfg` may leave it out, also one that a `cfg_attr` gives. `None` where that isn't known.
    pub(crate) fn keeps(&self, attr: &str, test: bool) -> Option<bool> {
        crate::source::keeps(attr, &|when| self.built_here(when, test))
    }

    /// Whether that build is known to have what is under all of `attrs`. Where [`Config::leaves_out`] says no too, that isn't known.
    pub(crate) fn surely_has<'a>(&self, test: bool, mut attrs: impl Iterator<Item = &'a str>) -> bool {
        let known = |when: &str| self.surely_here(when, test);
        self.only_built && attrs.all(|text| crate::source::keeps(text, &known) == Some(true))
    }

    /// Those of the `builds` that count for what is under the predicates `cfgs` in a crate that has the builds `of_crate`: all of them,
    /// or those that the crate has and [`Config::leaves_out`] doesn't say.
    pub(crate) fn not_left_out(&self, of_crate: Builds, builds: &[bool], cfgs: &[&str]) -> Vec<bool> {
        let attrs: Vec<String> = if self.only_built { cfgs.iter().map(|cfg| format!("cfg({cfg})")).collect() } else { Vec::new() };
        let has = |test: bool| !self.only_built || of_crate.all().contains(&test);
        builds.iter().copied().filter(|&test| has(test) && !self.leaves_out(test, attrs.iter().map(String::as_str))).collect()
    }

    /// The level of `lint` at a place, from the manifest's level through the crate root's attributes and then
    /// `attrs`, the attribute texts above the place, outermost first (as [`crate::modtree::attr_text`] gives them). `test`
    /// says whether the build is one with `cfg(test)`, for a `cfg_attr`.
    /// The innermost attribute naming the lint or one of its groups decides, as rustc does, except that nothing
    /// lowers `forbid`. A lint that this leaves at warn then gets the level of `warnings` there, which the attributes
    /// that name it decide by themselves: `#[warn(x)]` in a crate with `#![deny(warnings)]` is at deny. What is at warn may
    /// not be printed all the same: [`Config::is_silent`].
    ///
    /// A `cfg_attr` for a feature or a target counts when it is known to hold where clippy runs ([`cfg::holds_here`]). It doesn't
    /// for a place that such a run leaves out, as `cfgs`, the predicates it is under, say: that isn't there with this `cfg_attr`.
    pub(crate) fn level_at<'a>(&self, lint: Lint, test: bool, cfgs: &[&str], attrs: impl Iterator<Item = &'a str>) -> Level {
        if self.on.has(lint) { self.level_if_on(lint, test, cfgs, attrs) } else { Level::Allow }
    }

    /// [`Config::level_at`] of a lint that may not be checked: what it would be if it were.
    pub(crate) fn level_if_on<'a>(&self, lint: Lint, test: bool, cfgs: &[&str], attrs: impl Iterator<Item = &'a str>) -> Level {
        if self.force_warn.contains(&lint) {
            return Level::Warn;
        }
        let own = self.levels.get(&lint).copied().unwrap_or(Set { level: Level::Allow, by_group: false });
        self.level_from(own, Level::Allow, &|name| names(lint, name), test, cfgs, attrs)
    }

    /// Whether clippy has `aside` at allow, where [`Config::level_if_on`] says the level of a ported lint. An `expect` keeps
    /// quiet what it names, but it is no `allow`: clippy's `is_lint_allowed` says no of it. Any other level says that here, and
    /// one that `warnings` doesn't change.
    pub(crate) fn allows<'a>(&self, aside: Aside, test: bool, cfgs: &[&str], attrs: impl Iterator<Item = &'a str>) -> bool {
        let own = self.asides.get(&aside).copied().unwrap_or(aside.default_level());
        self.level_from(own, Level::Deny, &|name| aside.named(name), test, cfgs, attrs) == Level::Allow
    }

    /// [`Config::allows`] for a lint that nagz has, checked or not.
    pub(crate) fn allows_lint<'a>(&self, lint: Lint, test: bool, cfgs: &[&str], attrs: impl Iterator<Item = &'a str>) -> bool {
        if self.force_warn.contains(&lint) {
            return false;
        }
        let own = self.levels.get(&lint).copied().unwrap_or(Set { level: Level::Allow, by_group: false });
        self.level_from(own, Level::Deny, &|name| names(lint, name), test, cfgs, attrs) == Level::Allow
    }

    /// The level that `own`, a manifest's, comes to by the command line and by `attrs`; `expect`
    /// is the level that an `expect` sets, and `named` says how a name names the lint.
    fn level_from<'a>(
        &self,
        mut own: Set,
        expect: Level,
        named: &dyn Fn(&str) -> Option<bool>,
        test: bool,
        cfgs: &[&str],
        attrs: impl Iterator<Item = &'a str>,
    ) -> Level {
        for (name, level) in &self.command_line {
            if let Some(by_group) = named(name) {
                own = after_flag(own, Set { level: *level, by_group });
            }
        }
        let mut warnings = Set { level: warnings_level(self.warnings, self.deny_warnings), by_group: true };
        let here = |when: &str| cfg::holds_here(when, test, &self.features, self.build_target.as_deref());
        let is_built = LazyCell::new(|| cfgs.iter().all(|when| here(when) != Some(false)));
        let holds = |when: &str| cfg::holds(when, test).unwrap_or_else(|| here(when) == Some(true) && *is_built);
        let mut apply = |text: &str| {
            if let Some(next) = crate::source::text_level_with(expect, text, &holds, named) {
                own = after_attribute(own, next);
            }
            if let Some(next) = crate::source::text_level_with(expect, text, &holds, &|name| (name == WARNINGS).then_some(true)) {
                warnings = after_attribute(warnings, next);
            }
        };
        self.crate_levels.iter().for_each(|text| apply(text));
        attrs.for_each(apply);
        self.capped(reported(own.level, warnings.level))
    }

    /// The levels that `lint` is reported at: [`Config::level_at`] in each of the `builds`, which have the code and say
    /// whether they have `cfg(test)`. clippy prints a finding for each, but for what it keeps to itself ([`Config::is_silent`]).
    pub(crate) fn levels_at(&self, lint: Lint, builds: &[bool], cfgs: &[&str], attrs: &[&str]) -> BTreeSet<Level> {
        if !self.on.has(lint) {
            return BTreeSet::new();
        }
        let mut texts = self.crate_levels.iter().map(String::as_str).chain(attrs.iter().copied());
        // Nothing else depends on the build.
        let differ = texts.any(|t| t.starts_with("cfg_attr("));
        let builds = if differ { builds } else { &builds[..builds.len().min(1)] };
        let levels = builds.iter().map(|&test| self.level_if_on(lint, test, cfgs, attrs.iter().copied()));
        levels.filter(|&l| l != Level::Allow && !self.is_silent(lint, l)).collect()
    }

    /// Apply a `clippy.toml`: the options that the ported lints read, which are the fields of [`Config`] named after
    /// one. Other keys that clippy has are its business.
    ///
    /// # Errors
    /// Clippy refuses the file: it isn't TOML, or a key is unknown or has a value of the wrong type.
    pub fn apply_clippy_toml(&mut self, text: &str) -> Result<(), String> {
        let (doc, _) = manifest::clippy_toml(text).map_err(|e| format!("clippy.toml: {e}"))?;
        self.take_clippy_toml(&doc, Loaded::of(text));
        Ok(())
    }

    /// [`Config::apply_clippy_toml`] from what [`manifest::clippy_toml`] read, and what the text is to clippy.
    pub(crate) fn take_clippy_toml(&mut self, doc: &toml::Table, loaded: Loaded) {
        self.loaded = loaded;
        let count = |key: &str| doc.get(key).and_then(toml::Value::as_integer).and_then(|n| u64::try_from(n).ok());
        if let Some(n) = count("too-many-arguments-threshold") {
            self.too_many_arguments_threshold = usize::try_from(n).unwrap_or(usize::MAX);
        }
        self.type_complexity_threshold = count("type-complexity-threshold").unwrap_or(self.type_complexity_threshold);
        for (key, flag) in [
            ("allow-unwrap-in-tests", &mut self.allow_unwrap_in_tests),
            ("allow-unwrap-in-consts", &mut self.allow_unwrap_in_consts),
            ("allow-expect-in-tests", &mut self.allow_expect_in_tests),
            ("allow-expect-in-consts", &mut self.allow_expect_in_consts),
            ("allow-panic-in-tests", &mut self.allow_panic_in_tests),
            ("allow-comparison-to-zero", &mut self.allow_comparison_to_zero),
            ("allow-indexing-slicing-in-tests", &mut self.allow_indexing_slicing_in_tests),
            ("suppress-restriction-lint-in-const", &mut self.suppress_restriction_lint_in_const),
            ("allow-dbg-in-tests", &mut self.allow_dbg_in_tests),
            ("allow-one-hash-in-raw-strings", &mut self.allow_one_hash_in_raw_strings),
            ("allow-print-in-tests", &mut self.allow_print_in_tests),
            ("unreadable-literal-lint-fractions", &mut self.lint_fractions),
            ("semicolon-inside-block-ignore-singleline", &mut self.semicolon_inside_block_ignore_singleline),
            ("semicolon-outside-block-ignore-multiline", &mut self.semicolon_outside_block_ignore_multiline),
            ("check-private-items", &mut self.check_private_items),
        ] {
            *flag = doc.get(key).and_then(toml::Value::as_bool).unwrap_or(*flag);
        }
        for (key, field) in [
            ("cognitive-complexity-threshold", &mut self.cognitive_complexity_threshold),
            ("too-many-lines-threshold", &mut self.too_many_lines_threshold),
            ("max-struct-bools", &mut self.max_struct_bools),
            ("literal-representation-threshold", &mut self.literal_representation_threshold),
            ("max-fn-params-bools", &mut self.max_fn_params_bools),
            ("max-trait-bounds", &mut self.max_trait_bounds),
            ("struct-field-name-threshold", &mut self.struct_field_name_threshold),
        ] {
            *field = count(key).unwrap_or(*field);
        }
        // Its old name is read as the new one.
        if !doc.contains_key("cognitive-complexity-threshold") {
            self.cognitive_complexity_threshold = count("cyclomatic-complexity-threshold").unwrap_or(self.cognitive_complexity_threshold);
        }
        for (key, flag) in [
            ("accept-comment-above-attributes", &mut self.accept_comment_above_attributes),
            ("accept-comment-above-statement", &mut self.accept_comment_above_statement),
        ] {
            *flag = doc.get(key).and_then(toml::Value::as_bool).unwrap_or(*flag);
        }
        // [`manifest::clippy_toml`] has refused a list that isn't one of paths.
        for (key, field) in [
            ("await-holding-invalid-types", &mut self.await_holding_invalid_types),
            ("disallowed-fields", &mut self.disallowed_fields),
            ("disallowed-macros", &mut self.disallowed_macros),
            ("disallowed-methods", &mut self.disallowed_methods),
            ("disallowed-types", &mut self.disallowed_types),
        ] {
            if let Some(list) = doc.get(key).and_then(|v| DisallowedPath::list(key, v).ok()) {
                *field = list;
            }
        }
        if let Some(list) = doc.get("enforced-import-renames").and_then(|v| ImportRename::list(v).ok()) {
            self.enforced_import_renames = list;
        }
        for entry in doc.get("standard-macro-braces").and_then(toml::Value::as_array).into_iter().flatten() {
            let text = |key: &str| entry.get(key).and_then(toml::Value::as_str);
            if let (Some(name), Some(brace)) = (text("name"), text("brace").and_then(|b| b.chars().next())) {
                self.macro_braces.push((name.to_string(), brace));
            }
        }
        // What is wrong in them was refused when the file was read ([`check_options`]).
        let _ = self.docs.apply(doc);
        let _ = self.imports.apply(doc);
        let _ = self.names.apply(doc);
        let _ = self.item_lints.apply(doc);
        let _ = self.numbers.apply(doc);
        if let Some(version) = doc.get("msrv").and_then(toml::Value::as_str) {
            self.elides_no_static = is_before(version, 17);
        }
        self.flow.take_clippy_toml(doc);
        self.items.apply(doc);
    }

    /// Take the edition and `rust-version` of the package that the manifest `doc` describes: its own, or those of the
    /// root's `[workspace.package]` (`workspace`, which has been through [`Config::take_workspace_package`]) when it says
    /// `.workspace = true`. A package with no edition is in 2015.
    pub(crate) fn apply_package(&mut self, doc: &toml::Table, workspace: &Config) {
        let package = doc.get("package").and_then(toml::Value::as_table);
        let key = |name: &str| package.and_then(|p| p.get(name));
        let inherited = |value: Option<&toml::Value>| value.and_then(|v| v.get("workspace")).and_then(toml::Value::as_bool) == Some(true);
        self.edition =
            if inherited(key("edition")) { workspace.workspace_package } else { key("edition").and_then(year_of) }.unwrap_or(2015);
    }

    /// Apply the lint tables of one manifest on top of `self`: `[workspace.lints.*]` when
    /// `workspace` is true (the root), else `[lints.*]`, which `workspace = true` hands to the
    /// root's. A lint this tool doesn't port is ignored; a malformed entry is an error naming it.
    ///
    /// # Errors
    /// The manifest isn't TOML, or cargo refuses its lints, such as one whose level isn't `allow`, `warn`, `deny` or
    /// `forbid`.
    pub fn apply_manifest(&mut self, text: &str, workspace: bool) -> Result<(), String> {
        let doc = manifest::toml(text)?;
        let lints = manifest::lints(&doc, workspace)?.unwrap_or_default();
        if let Some(tool) = lints.no_tool.as_ref().filter(|_| !workspace) {
            return Err(format!("rustc knows no tool `{tool}` with lints"));
        }
        if workspace {
            self.take_workspace_package(&doc);
        }
        self.take_lints(&lints);
        if doc.contains_key("package") {
            let of_lints = if workspace || lints.inherits { doc.get("workspace").and_then(|w| w.get("lints")) } else { doc.get("lints") };
            self.check_cfg = Some(Arc::new(CheckCfg::of(&doc, of_lints.and_then(toml::Value::as_table), &[], &self.features)));
        }
        Ok(())
    }

    /// Keep the edition in `[workspace.package]` of the root's manifest `doc`, for [`Config::apply_package`]; its
    /// `rust-version` is read by [`crate::syntax::flow::Flow::apply_package`].
    pub(crate) fn take_workspace_package(&mut self, doc: &toml::Table) {
        if let Some(package) = doc.get("workspace").and_then(|w| w.get("package")).and_then(toml::Value::as_table) {
            self.workspace_package = package.get("edition").and_then(year_of);
        }
    }

    /// Set the levels that a manifest gives. A group's name sets every lint in it.
    pub(crate) fn take_lints(&mut self, lints: &manifest::Lints) {
        for (name, level) in &lints.levels {
            let level = *level;
            if name == WARNINGS {
                self.warnings = level;
                self.no_warnings = level == Level::Allow;
            }
            if name == "clippy::restriction" && level > Level::Allow {
                self.restriction_on_command_line = true;
            }
            for &lint in Lint::ALL {
                if let Some(by_group) = names(lint, name) {
                    let next = Set { level, by_group };
                    self.levels.entry(lint).and_modify(|held| *held = after_flag(*held, next)).or_insert(next);
                }
            }
            for aside in Aside::ALL {
                if let Some(by_group) = aside.named(name) {
                    let own = self.asides.entry(aside).or_insert(aside.default_level());
                    *own = after_flag(*own, Set { level, by_group });
                }
            }
        }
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

    #[test]
    fn a_lints_old_name_sets_its_level() {
        use Level::{Allow, Deny};
        // `option_unwrap_used` is `unwrap_used`, which is off by default.
        assert_eq!(levels(&Config::default(), "#![deny(clippy::option_unwrap_used)]").1, Deny);
        assert_eq!(levels(&Config::default(), "#![deny(clippy::unwrap_used)] #![allow(clippy::result_unwrap_used)]").1, Allow);
        // A name nobody has is none.
        assert_eq!(levels(&Config::default(), "#![deny(clippy::unwarp_used)]").1, Allow);
        // On the command line and in a manifest too.
        let mut config = Config::default();
        config.set_on_command_line("clippy::option_unwrap_used", Deny);
        assert!(Config::knows("clippy::option_unwrap_used"));
        assert_eq!(levels(&config, "").1, Deny);
        let mut config = Config::default();
        config.apply_manifest("[lints.clippy]\noption_unwrap_used = \"deny\"\n", false).unwrap();
        assert_eq!(levels(&config, "").1, Deny);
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

    /// Clippy 1.100.1's answers for `-F` twice and for a manifest's two (2026-12-23): the first holds, where of two attributes the
    /// last does.
    #[test]
    fn the_first_forbid_of_the_flags_says_whether_a_group_s_can_be_lowered() {
        let (all, lint) = ("clippy::all", "clippy::needless_bool");
        let allow = "#![allow(clippy::needless_bool)]";
        for (flags, want) in [([all, lint], Level::Allow), ([lint, all], Level::Forbid)] {
            let mut config = Config::default();
            for name in flags {
                config.set_on_command_line(name, Level::Forbid);
            }
            assert_eq!(levels(&config, allow).0, want, "{flags:?}");
        }
        let mut config = Config::default();
        let both = "[lints.clippy]\nall = { level = \"forbid\", priority = -1 }\nneedless_bool = \"forbid\"\n";
        config.apply_manifest(both, false).expect("valid");
        assert_eq!(levels(&config, allow).0, Level::Allow);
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
            let text = format!("{attrs}\npub fn f(c: bool) -> bool {{ if c {{ true }} else {{ false }} }}\n");
            lint_source(&text, &Config::default()).iter().map(|f| f.level).collect::<Vec<_>>()
        };
        for (attrs, want) in [
            ("#![cfg_attr(not(test), deny(warnings))]", &[Warn, Deny][..]),
            ("#![cfg_attr(test, deny(warnings))]", &[Warn, Deny]),
            ("#![cfg_attr(not(test), allow(warnings))]", &[Warn]),
            ("#![cfg_attr(test, allow(warnings))]", &[Warn]),
            ("#![cfg_attr(not(docsrs), allow(warnings), deny(clippy::needless_bool))]", &[Deny]),
            ("#![cfg_attr(docsrs, allow(warnings))]", &[Warn]),
            // A text by itself is of no package, so the feature is off.
            ("#![cfg_attr(feature = \"a\", allow(warnings))]", &[Warn]),
            ("#![cfg_attr(not(docsrs), cfg_attr(not(miri), deny(warnings)))]", &[Deny]),
        ] {
            assert_eq!(all(attrs), want, "{attrs}");
        }
        // Code that isn't there with the `cfg_attr` hasn't its level.
        let lacks = "#![cfg_attr(not(feature = \"a\"), deny(warnings))]\n";
        assert_eq!((all(lacks), all(&format!("{lacks}#[cfg(feature = \"a\")]"))), (vec![Deny], vec![Warn]));
        let within = |cfg: &str| all(&format!("#![cfg_attr(not(test), deny(warnings))]\n#[cfg({cfg})]"));
        assert_eq!(within("all(test, not(miri))"), [Warn]);
        assert_eq!(within("not(test)"), [Deny]);
        assert_eq!(within("any(test, feature = \"a\")"), [Warn]);
        assert_eq!(within("feature = \"a\""), [Warn, Deny]);
    }

    /// #42 (3): within a priority cargo passes the lints by name, backwards, so of `style` and `needless_return` the group
    /// comes last and wins; clippy 1.100.1 (2026-12-21) reports `return 1;` with the first manifest and not the second.
    #[test]
    fn a_group_and_a_lint_at_one_priority_go_by_name_backwards() {
        let level = |manifest: &str| {
            let mut config = Config::default();
            config.apply_manifest(manifest, false).expect("valid");
            config.level(Lint::NeedlessReturn)
        };
        assert_eq!(level("[lints.clippy]\nneedless_return = \"warn\"\nstyle = { level = \"allow\", priority = 0 }\n"), Level::Warn);
        assert_eq!(level("[lints.clippy]\nneedless_return = \"allow\"\nstyle = { level = \"warn\", priority = 0 }\n"), Level::Allow);
        // `all`, the first by name, is the last given, and a lower priority is what puts it first.
        assert_eq!(level("[lints.clippy]\nall = \"allow\"\nneedless_return = \"deny\"\n"), Level::Allow);
        assert_eq!(level("[lints.clippy]\nall = { level = \"allow\", priority = -1 }\nneedless_return = \"deny\"\n"), Level::Deny);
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
            ("allow", true, "#![warn(warnings)]", Level::Warn),
            ("allow", false, "#![warn(warnings)]", Level::Allow),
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
